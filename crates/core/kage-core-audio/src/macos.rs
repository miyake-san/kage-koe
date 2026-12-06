//! Backend macOS seguro sobre a ponte C-ABI `KageMacAudio` (Process Tap + microfone).
//!
//! Os callbacks C empurram direto nos anéis SPSC (RT-safe). Garantias usadas no `unsafe`:
//! - Cada canal tem um único produtor tocado por um único thread de origem: o IOProc do
//!   Aggregate Device (sistema) ou o thread de áudio do `AVAudioEngine` (mic). Os dois nunca
//!   compartilham um produtor.
//! - `kage_audio_tap_destroy` garante que nenhum callback roda após o retorno; só então o estado
//!   é liberado.

use std::cell::UnsafeCell;
use std::ffi::{c_void, CStr, CString};
use std::os::raw::c_char;

use kage_core_bus::{AudioChannelSource, CaptureMode};

use crate::macos_ffi::*;
use crate::ring::PcmProducer;
use crate::{
    AudioCaptureBackend, AudioError, BackendEvent, BackendEventSink, CaptureConfig, CaptureSinks,
    MicDeviceSelection,
};

struct CallbackState {
    mic: UnsafeCell<Option<PcmProducer>>,
    system: UnsafeCell<Option<PcmProducer>>,
    events: Option<BackendEventSink>,
}

// SAFETY: ver o comentário do módulo: cada `UnsafeCell` é acessada por exatamente um thread.
unsafe impl Sync for CallbackState {}

unsafe extern "C" fn on_pcm(
    user: *mut c_void,
    channel: u32,
    sample_rate_hz: u32,
    num_channels: u16,
    num_frames: u32,
    data: *const f32,
    host_time_ns: u64,
) {
    if user.is_null() || data.is_null() {
        return;
    }
    // SAFETY: `user` aponta para o `CallbackState` vivo enquanto o tap existir.
    let state = unsafe { &*(user as *const CallbackState) };
    let cell = if channel == KAGE_CHANNEL_SYSTEM_AUDIO {
        &state.system
    } else {
        &state.mic
    };
    // SAFETY: produtor exclusivo deste canal/thread (ver módulo).
    if let Some(producer) = unsafe { (*cell.get()).as_mut() } {
        let len = num_frames as usize * usize::from(num_channels.max(1));
        // SAFETY: a ponte garante `num_frames * num_channels` amostras válidas durante a chamada.
        let samples = unsafe { std::slice::from_raw_parts(data, len) };
        producer.push_interleaved(sample_rate_hz, num_channels, samples, host_time_ns);
    }
}

unsafe extern "C" fn on_event(
    user: *mut c_void,
    kind: u32,
    channel: u32,
    value: u32,
    detail: *const c_char,
) {
    if user.is_null() {
        return;
    }
    // SAFETY: idem `on_pcm`; executa na fila de controle (fora do RT).
    let state = unsafe { &*(user as *const CallbackState) };
    let Some(sink) = &state.events else { return };
    let detail = if detail.is_null() {
        String::new()
    } else {
        // SAFETY: string UTF-8 terminada em NUL válida durante a chamada.
        unsafe { CStr::from_ptr(detail) }
            .to_string_lossy()
            .into_owned()
    };
    let channel = if channel == KAGE_CHANNEL_SYSTEM_AUDIO {
        AudioChannelSource::SystemAudio
    } else {
        AudioChannelSource::LocalMic
    };
    let event = match kind {
        KAGE_EVENT_DEVICE_SWITCHED | KAGE_EVENT_SAMPLE_RATE_CHANGED => {
            BackendEvent::DeviceSwitched {
                channel,
                device_name: detail,
                sample_rate_hz: value,
            }
        }
        KAGE_EVENT_DEVICE_DISCONNECTED => BackendEvent::DeviceDisconnected { channel, detail },
        KAGE_EVENT_TARGET_PID_EXITED => BackendEvent::TargetProcessExited { pid: value },
        KAGE_EVENT_STREAM_RESTARTED => BackendEvent::StreamRestarted {
            channel,
            stalled_ms: value,
            reason: detail,
        },
        _ => return,
    };
    sink(event);
}

fn status_error(code: i32) -> AudioError {
    match code {
        KAGE_AUDIO_ERR_TCC_DENIED => {
            AudioError::PermissionOrSilence("microfone negado no TCC".into())
        }
        KAGE_AUDIO_ERR_UNSUPPORTED_OS => {
            AudioError::DeviceUnavailable("Process Tap exige macOS 14.2+".into())
        }
        KAGE_AUDIO_ERR_INVALID_ARG => {
            AudioError::DeviceUnavailable("configuração inválida (PIDs sem áudio?)".into())
        }
        KAGE_AUDIO_ERR_TAP_CREATE_FAILED => {
            AudioError::DeviceUnavailable("falha ao criar o Process Tap".into())
        }
        KAGE_AUDIO_ERR_AGGREGATE_FAILED => {
            AudioError::DeviceUnavailable("falha ao criar o Aggregate Device".into())
        }
        KAGE_AUDIO_ERR_IOPROC_FAILED => {
            AudioError::DeviceUnavailable("falha ao iniciar o I/O de áudio".into())
        }
        other => AudioError::DeviceUnavailable(format!("erro interno da ponte de áudio ({other})")),
    }
}

/// Captura dual-track via Core Audio Process Tap (sistema) + `AVAudioEngine` (mic).
#[derive(Default)]
pub struct MacProcessTapBackend {
    handle: Option<std::ptr::NonNull<c_void>>,
    state: Option<Box<CallbackState>>,
}

// SAFETY: o handle opaco é usado apenas pelas funções C-ABI, que serializam internamente.
unsafe impl Send for MacProcessTapBackend {}

impl MacProcessTapBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl AudioCaptureBackend for MacProcessTapBackend {
    fn backend_name(&self) -> &'static str {
        "macos-process-tap"
    }

    fn start(&mut self, config: &CaptureConfig, sinks: CaptureSinks) -> Result<(), AudioError> {
        if self.handle.is_some() {
            return Err(AudioError::DeviceUnavailable("captura já iniciada".into()));
        }
        let capture_system = sinks.system.is_some() && config.mode == CaptureMode::MeetingDualTrack;
        let state = Box::new(CallbackState {
            mic: UnsafeCell::new(sinks.mic),
            system: UnsafeCell::new(if capture_system { sinks.system } else { None }),
            events: sinks.events,
        });
        let (mic_selection, mic_uid) = match &config.mic_device {
            MicDeviceSelection::Auto => (KAGE_MIC_AUTO, None),
            MicDeviceSelection::SystemDefault => (KAGE_MIC_SYSTEM_DEFAULT, None),
            MicDeviceSelection::Uid(uid) => (
                KAGE_MIC_DEVICE_UID,
                Some(CString::new(uid.as_str()).map_err(|_| {
                    AudioError::DeviceUnavailable("UID de microfone com byte NUL".into())
                })?),
            ),
        };
        let tap_config = KageTapStartConfig {
            capture_system_audio: capture_system,
            // SAFETY: leitura antes de qualquer callback existir.
            capture_microphone: unsafe { (*state.mic.get()).is_some() },
            exclude_self_pid: true,
            target_pids: config.target_process_pids.as_ptr(),
            target_pids_len: config.target_process_pids.len(),
            preferred_sample_rate_hz: 0,
            mic_selection,
            // A ponte copia a string em `tap_create`; `mic_uid` só precisa viver até lá.
            mic_device_uid: mic_uid.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
        };
        let user = &*state as *const CallbackState as *mut c_void;
        let mut raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: ponteiros válidos; `state` vive em `self` até depois do destroy.
        let code = unsafe {
            kage_audio_tap_create(&tap_config, Some(on_pcm), Some(on_event), user, &mut raw)
        };
        if code != KAGE_AUDIO_OK {
            return Err(status_error(code));
        }
        let handle =
            std::ptr::NonNull::new(raw).ok_or_else(|| status_error(KAGE_AUDIO_ERR_INTERNAL))?;
        // SAFETY: handle recém-criado.
        let code = unsafe { kage_audio_tap_start(handle.as_ptr()) };
        if code != KAGE_AUDIO_OK {
            // SAFETY: destroy libera tudo; nenhum callback após o retorno.
            unsafe { kage_audio_tap_destroy(handle.as_ptr()) };
            return Err(status_error(code));
        }
        self.handle = Some(handle);
        self.state = Some(state);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), AudioError> {
        if let Some(handle) = self.handle.take() {
            // SAFETY: handle válido; após destroy nenhum callback roda e o estado pode ser liberado.
            unsafe {
                kage_audio_tap_stop(handle.as_ptr());
                kage_audio_tap_destroy(handle.as_ptr());
            }
        }
        // Descarta os produtores: os consumidores enxergam o fim do stream.
        self.state = None;
        Ok(())
    }
}

impl Drop for MacProcessTapBackend {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
