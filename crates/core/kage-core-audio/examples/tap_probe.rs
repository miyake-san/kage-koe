//! Probe manual do Core Audio Process Tap (dispara prompts TCC na primeira execução).
//!
//! ```bash
//! cargo run -p kage-core-audio --features macos-process-tap --example tap_probe -- 5
//! ```
//! Toque algum áudio (YouTube, Spotify, chamada) e fale no microfone durante a captura.
//! Saída esperada: frames > 0 e pico > 0 nos dois canais. Pico == 0 no sistema com frames > 0
//! indica bloqueio TCC silencioso (permita em Ajustes > Privacidade > Gravação de Áudio do Sistema).

#[cfg(all(target_os = "macos", feature = "macos-process-tap"))]
fn main() {
    use std::ffi::{c_void, CStr};
    use std::os::raw::c_char;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    use kage_core_audio::macos_ffi::*;

    #[derive(Default)]
    struct Meter {
        frames: [AtomicU64; 2],
        peak_bits: [AtomicU32; 2],
        rate: [AtomicU32; 2],
        channels: [AtomicU32; 2],
    }

    // RT-safe: apenas atômicos, sem alocação nem locks.
    unsafe extern "C" fn on_pcm(
        user: *mut c_void,
        channel: u32,
        rate: u32,
        channels: u16,
        frames: u32,
        data: *const f32,
        _host_ns: u64,
    ) {
        let meter = &*(user as *const Meter);
        let idx = (channel as usize).min(1);
        let samples = std::slice::from_raw_parts(data, frames as usize * channels as usize);
        let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        meter.frames[idx].fetch_add(u64::from(frames), Ordering::Relaxed);
        meter.peak_bits[idx].fetch_max(peak.to_bits(), Ordering::Relaxed); // f32 >= 0: ordem de bits = ordem numérica
        meter.rate[idx].store(rate, Ordering::Relaxed);
        meter.channels[idx].store(u32::from(channels), Ordering::Relaxed);
    }

    unsafe extern "C" fn on_event(
        _: *mut c_void,
        kind: u32,
        channel: u32,
        value: u32,
        detail: *const c_char,
    ) {
        let detail = if detail.is_null() {
            String::new()
        } else {
            CStr::from_ptr(detail).to_string_lossy().into_owned()
        };
        eprintln!("evento kind={kind} canal={channel} valor={value} {detail}");
    }

    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    println!(
        "ABI v{} | Process Tap suportado: {} | Mic TCC: {:?}",
        abi_version(),
        is_process_tap_supported(),
        mic_permission()
    );

    let meter = Box::new(Meter::default());
    let config = KageTapStartConfig {
        capture_system_audio: true,
        capture_microphone: true,
        exclude_self_pid: true,
        target_pids: std::ptr::null(),
        target_pids_len: 0,
        preferred_sample_rate_hz: 0,
        mic_selection: KAGE_MIC_AUTO,
        mic_device_uid: std::ptr::null(),
    };
    let mut handle: *mut c_void = std::ptr::null_mut();
    let user = &*meter as *const Meter as *mut c_void;
    // SAFETY: `meter` vive até depois do destroy; callbacks só tocam atômicos.
    unsafe {
        let s = kage_audio_tap_create(&config, Some(on_pcm), Some(on_event), user, &mut handle);
        assert_eq!(s, KAGE_AUDIO_OK, "tap_create falhou: {s}");
        let s = kage_audio_tap_start(handle);
        if s != KAGE_AUDIO_OK {
            kage_audio_tap_destroy(handle);
            panic!("tap_start falhou: {s} (−6 = microfone negado no TCC)");
        }
    }
    println!("Capturando por {secs}s…");
    std::thread::sleep(std::time::Duration::from_secs(secs));
    // SAFETY: handle válido; após destroy nenhum callback é invocado.
    unsafe {
        kage_audio_tap_stop(handle);
        kage_audio_tap_destroy(handle);
    }

    for (idx, name) in [(1usize, "Sistema"), (0, "Microfone")] {
        let frames = meter.frames[idx].load(Ordering::Relaxed);
        let peak = f32::from_bits(meter.peak_bits[idx].load(Ordering::Relaxed));
        let verdict = if frames == 0 {
            "✗ nenhum frame recebido"
        } else if peak == 0.0 {
            "⚠ só silêncio absoluto (TCC bloqueado ou nada tocando)"
        } else {
            "✓ OK"
        };
        println!(
            "{name:<10} {frames:>9} frames  {} Hz x{}  pico {peak:.4}  {verdict}",
            meter.rate[idx].load(Ordering::Relaxed),
            meter.channels[idx].load(Ordering::Relaxed)
        );
    }
}

#[cfg(not(all(target_os = "macos", feature = "macos-process-tap")))]
fn main() {
    eprintln!("Requer macOS e `--features macos-process-tap`.");
}
