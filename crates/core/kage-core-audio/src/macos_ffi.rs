//! Bindings C-ABI para a ponte Swift `KageMacAudio` (`native/macos-bridge/include/kage_mac_audio.h`).
//!
//! Disponível somente com `--features macos-process-tap` em macOS. O wrapper de sessão seguro
//! (callback RT → `rtrb` SPSC) chega com o pipeline lock-free (Marco 0, fatia 3).

use std::ffi::c_void;
use std::os::raw::c_char;

/// Deve coincidir com `KAGE_FFI_ABI_VERSION` em `kage_ffi.h`.
pub const EXPECTED_ABI_VERSION: u32 = 2;

pub const KAGE_AUDIO_OK: i32 = 0;
pub const KAGE_AUDIO_ERR_UNSUPPORTED_OS: i32 = -1;
pub const KAGE_AUDIO_ERR_INVALID_ARG: i32 = -2;
pub const KAGE_AUDIO_ERR_TAP_CREATE_FAILED: i32 = -3;
pub const KAGE_AUDIO_ERR_AGGREGATE_FAILED: i32 = -4;
pub const KAGE_AUDIO_ERR_IOPROC_FAILED: i32 = -5;
pub const KAGE_AUDIO_ERR_TCC_DENIED: i32 = -6;
pub const KAGE_AUDIO_ERR_INTERNAL: i32 = -99;

pub const KAGE_CHANNEL_LOCAL_MIC: u32 = 0;
pub const KAGE_CHANNEL_SYSTEM_AUDIO: u32 = 1;

pub const KAGE_EVENT_DEVICE_SWITCHED: u32 = 1;
pub const KAGE_EVENT_DEVICE_DISCONNECTED: u32 = 2;
pub const KAGE_EVENT_TARGET_PID_EXITED: u32 = 3;
pub const KAGE_EVENT_SAMPLE_RATE_CHANGED: u32 = 4;
pub const KAGE_EVENT_STREAM_RESTARTED: u32 = 5;

#[repr(C)]
pub struct KageTapStartConfig {
    pub capture_system_audio: bool,
    pub capture_microphone: bool,
    pub exclude_self_pid: bool,
    pub target_pids: *const u32,
    pub target_pids_len: usize,
    pub preferred_sample_rate_hz: u32,
}

pub type KageAudioPcmCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    channel: u32,
    sample_rate_hz: u32,
    num_channels: u16,
    num_frames: u32,
    interleaved_f32: *const f32,
    host_time_ns: u64,
);

pub type KageAudioEventCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    event_kind: u32,
    channel: u32,
    value_u32: u32,
    detail_utf8: *const c_char,
);

extern "C" {
    pub fn kage_ffi_abi_version() -> u32;
    pub fn kage_audio_is_process_tap_supported() -> bool;
    pub fn kage_audio_check_mic_tcc_status() -> i32;
    pub fn kage_audio_tap_create(
        config: *const KageTapStartConfig,
        pcm_cb: Option<KageAudioPcmCallback>,
        event_cb: Option<KageAudioEventCallback>,
        user_data: *mut c_void,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn kage_audio_tap_start(handle: *mut c_void) -> i32;
    pub fn kage_audio_tap_stop(handle: *mut c_void) -> i32;
    pub fn kage_audio_tap_destroy(handle: *mut c_void);
}

/// Status TCC do microfone (consultá-lo nunca dispara o prompt do sistema).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicPermission {
    NotDetermined,
    Restricted,
    Denied,
    Authorized,
}

pub fn abi_version() -> u32 {
    // SAFETY: função C pura sem argumentos.
    unsafe { kage_ffi_abi_version() }
}

pub fn is_process_tap_supported() -> bool {
    // SAFETY: consulta de disponibilidade do SO, sem estado.
    unsafe { kage_audio_is_process_tap_supported() }
}

pub fn mic_permission() -> MicPermission {
    // SAFETY: leitura de `AVCaptureDevice.authorizationStatus`, sem efeitos colaterais.
    match unsafe { kage_audio_check_mic_tcc_status() } {
        1 => MicPermission::Restricted,
        2 => MicPermission::Denied,
        3 => MicPermission::Authorized,
        _ => MicPermission::NotDetermined,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Estes testes não criam tap nem abrem o microfone: nenhum prompt TCC é disparado.

    #[test]
    fn swift_bridge_abi_matches() {
        assert_eq!(abi_version(), EXPECTED_ABI_VERSION);
    }

    #[test]
    fn process_tap_supported_on_this_mac() {
        assert!(is_process_tap_supported(), "Process Tap exige macOS 14.2+");
    }

    #[test]
    fn create_rejects_invalid_arguments_without_touching_hardware() {
        unsafe extern "C" fn noop_pcm(
            _: *mut c_void,
            _: u32,
            _: u32,
            _: u16,
            _: u32,
            _: *const f32,
            _: u64,
        ) {
        }
        let mut handle: *mut c_void = std::ptr::null_mut();
        let none = KageTapStartConfig {
            capture_system_audio: false,
            capture_microphone: false,
            exclude_self_pid: true,
            target_pids: std::ptr::null(),
            target_pids_len: 0,
            preferred_sample_rate_hz: 0,
        };
        // SAFETY: ponteiros válidos; a ponte valida argumentos antes de qualquer chamada ao HAL.
        let status = unsafe {
            kage_audio_tap_create(
                &none,
                Some(noop_pcm),
                None,
                std::ptr::null_mut(),
                &mut handle,
            )
        };
        assert_eq!(status, KAGE_AUDIO_ERR_INVALID_ARG);
        assert!(handle.is_null());

        // SAFETY: idem; config nulo é rejeitado.
        let status = unsafe {
            kage_audio_tap_create(
                std::ptr::null(),
                Some(noop_pcm),
                None,
                std::ptr::null_mut(),
                &mut handle,
            )
        };
        assert_eq!(status, KAGE_AUDIO_ERR_INVALID_ARG);
        // SAFETY: destroy aceita NULL.
        unsafe { kage_audio_tap_destroy(std::ptr::null_mut()) };
    }

    #[test]
    fn mic_permission_is_readable() {
        let _ = mic_permission();
    }
}
