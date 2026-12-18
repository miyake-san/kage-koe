//! Bindings C-ABI para a ponte Swift `KageMacAudio` (`native/macos-bridge/include/kage_mac_audio.h`).
//!
//! Disponível somente com `--features macos-process-tap` em macOS. O wrapper de sessão seguro
//! (callback RT → `rtrb` SPSC) chega com o pipeline lock-free (Marco 0, fatia 3).

use std::ffi::c_void;
use std::os::raw::c_char;

/// Deve coincidir com `KAGE_FFI_ABI_VERSION` em `kage_ffi.h`.
pub const EXPECTED_ABI_VERSION: u32 = 3;

pub const KAGE_MIC_AUTO: u32 = 0;
pub const KAGE_MIC_SYSTEM_DEFAULT: u32 = 1;
pub const KAGE_MIC_DEVICE_UID: u32 = 2;

pub const KAGE_TRANSPORT_BUILT_IN: u32 = 1;
pub const KAGE_TRANSPORT_BLUETOOTH: u32 = 2;
pub const KAGE_TRANSPORT_USB: u32 = 3;
pub const KAGE_TRANSPORT_VIRTUAL: u32 = 4;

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
    pub mic_selection: u32,
    pub mic_device_uid: *const c_char,
}

pub type KageInputDeviceCallback = unsafe extern "C" fn(
    user_data: *mut c_void,
    uid_utf8: *const c_char,
    name_utf8: *const c_char,
    transport_kind: u32,
    input_channels: u32,
    nominal_sample_rate_hz: u32,
    is_system_default: bool,
    is_auto_choice: bool,
);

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
    pub fn kage_audio_list_input_devices(
        cb: Option<KageInputDeviceCallback>,
        user_data: *mut c_void,
    ) -> i32;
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

/// Dispositivo de entrada visto pelo CoreAudio (enumerar não exige TCC nem abre stream).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDeviceInfo {
    pub uid: String,
    pub name: String,
    pub transport: Transport,
    pub input_channels: u32,
    pub nominal_sample_rate_hz: u32,
    pub is_system_default: bool,
    /// O que `MicDeviceSelection::Auto` escolheria agora.
    pub is_auto_choice: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    BuiltIn,
    Bluetooth,
    Usb,
    Virtual,
    Other,
}

pub fn list_input_devices() -> Vec<InputDeviceInfo> {
    unsafe extern "C" fn collect(
        user: *mut c_void,
        uid: *const c_char,
        name: *const c_char,
        transport: u32,
        channels: u32,
        rate: u32,
        is_default: bool,
        is_auto: bool,
    ) {
        // SAFETY: `user` é o `Vec` abaixo; as strings são válidas durante a chamada.
        let out = unsafe { &mut *(user as *mut Vec<InputDeviceInfo>) };
        let text = |p: *const c_char| {
            if p.is_null() {
                String::new()
            } else {
                unsafe { std::ffi::CStr::from_ptr(p) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        out.push(InputDeviceInfo {
            uid: text(uid),
            name: text(name),
            transport: match transport {
                KAGE_TRANSPORT_BUILT_IN => Transport::BuiltIn,
                KAGE_TRANSPORT_BLUETOOTH => Transport::Bluetooth,
                KAGE_TRANSPORT_USB => Transport::Usb,
                KAGE_TRANSPORT_VIRTUAL => Transport::Virtual,
                _ => Transport::Other,
            },
            input_channels: channels,
            nominal_sample_rate_hz: rate,
            is_system_default: is_default,
            is_auto_choice: is_auto,
        });
    }
    let mut devices: Vec<InputDeviceInfo> = Vec::new();
    // SAFETY: o callback é síncrono; `devices` vive durante toda a chamada.
    unsafe { kage_audio_list_input_devices(Some(collect), &mut devices as *mut _ as *mut c_void) };
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    // Estes testes não criam tap nem abrem o microfone: nenhum prompt TCC é disparado.

    #[test]
    fn lists_input_devices_with_a_single_auto_choice() {
        let devices = list_input_devices();
        for d in &devices {
            eprintln!("{d:?}");
        }
        if !devices.is_empty() {
            assert_eq!(devices.iter().filter(|d| d.is_auto_choice).count(), 1);
            assert!(devices
                .iter()
                .all(|d| d.input_channels > 0 && !d.uid.is_empty()));
            // Política: `auto` evita Bluetooth (HFP) e dispositivos virtuais (ex.: Perssua) quando
            // há mic embutido; nunca escolhe um virtual se existir um dispositivo físico.
            let default_is_avoided = devices.iter().any(|d| {
                d.is_system_default
                    && matches!(d.transport, Transport::Bluetooth | Transport::Virtual)
            });
            let has_builtin = devices.iter().any(|d| d.transport == Transport::BuiltIn);
            let has_physical = devices.iter().any(|d| d.transport != Transport::Virtual);
            let auto = devices.iter().find(|d| d.is_auto_choice).unwrap();
            if default_is_avoided && has_builtin {
                assert_eq!(auto.transport, Transport::BuiltIn);
            }
            if has_physical {
                assert_ne!(auto.transport, Transport::Virtual);
            }
        }
    }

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
            mic_selection: KAGE_MIC_AUTO,
            mic_device_uid: std::ptr::null(),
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
