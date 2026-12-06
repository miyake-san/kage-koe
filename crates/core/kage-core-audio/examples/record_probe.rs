//! Probe manual do pipeline completo: Process Tap + mic → anéis SPSC → ingestão → `audio.wav`.
//!
//! ```bash
//! cargo run -p kage-core-audio --features macos-process-tap --example record_probe -- 10
//! ```
//! Grava N segundos em uma pasta temporária e imprime o relatório. O arquivo é estéreo:
//! canal esquerdo = microfone, canal direito = áudio do sistema. Troque a saída de áudio
//! (alto-falante ↔ AirPods) durante a gravação para testar a reconstrução do Aggregate Device.

#[cfg(all(target_os = "macos", feature = "macos-process-tap"))]
fn main() {
    use std::sync::Arc;
    use std::time::Duration;

    use kage_core_audio::macos::MacProcessTapBackend;
    use kage_core_audio::*;
    use kage_core_bus::{CaptureMode, CoreEvent, EventBus};

    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let dir = std::env::temp_dir().join(format!("kage-record-probe-{stamp}"));

    let bus = EventBus::new(64);
    let mut events = bus.subscribe();
    let session_id = uuid_like();

    let (mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
    let (sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
    let (mic_stats, sys_stats) = (mic_p.stats(), sys_p.stats());
    let cfg = IngestConfig::new(session_id, dir.clone(), CaptureMode::MeetingDualTrack);
    let worker = AudioIngestWorker::spawn(
        cfg,
        IngestInputs {
            mic: Some(mic_c),
            system: Some(sys_c),
        },
        Box::new(NullAnalysisSink),
        Some(bus.clone()),
    )
    .expect("falha ao iniciar a ingestão");

    let event_bus = bus.clone();
    let on_backend_event: BackendEventSink = Arc::new(move |ev: BackendEvent| {
        eprintln!("[backend] {ev:?}");
        if let Some(core) = ev.to_core_event(session_id) {
            event_bus.publish(core);
        }
    });
    let mut backend = MacProcessTapBackend::new();
    backend
        .start(
            &CaptureConfig::default(),
            CaptureSinks {
                mic: Some(mic_p),
                system: Some(sys_p),
                events: Some(on_backend_event),
            },
        )
        .expect("falha ao iniciar a captura");

    println!("Gravando {secs}s em {} …", dir.display());
    println!("  seg | mic frames/s | sistema frames/s   (esperado ~48000 em cada)");
    let (mut last_mic, mut last_sys) = (0u64, 0u64);
    for tick in 1..=secs * 10 {
        std::thread::sleep(Duration::from_millis(100));
        if tick % 10 == 0 {
            use std::sync::atomic::Ordering::Relaxed;
            let (mic, sys) = (
                mic_stats.received_frames.load(Relaxed),
                sys_stats.received_frames.load(Relaxed),
            );
            let flag = |d: u64| if d == 0 { " ✗ parado" } else { "" };
            println!(
                "  {:>3} | {:>12}{} | {:>16}{}",
                tick / 10,
                mic - last_mic,
                flag(mic - last_mic),
                sys - last_sys,
                flag(sys - last_sys)
            );
            (last_mic, last_sys) = (mic, sys);
        }
        while let Ok(ev) = events.try_recv() {
            match ev {
                CoreEvent::AudioSilenceWarning {
                    channel, message, ..
                } => eprintln!("⚠ {channel:?}: {message}"),
                CoreEvent::AudioDeviceSwitched {
                    device_name,
                    new_sample_rate_hz,
                    ..
                } => {
                    eprintln!("🔁 saída trocada para {device_name} ({new_sample_rate_hz} Hz)")
                }
                _ => {}
            }
        }
    }
    backend.stop().expect("falha ao parar a captura");
    let report = worker.stop().expect("falha ao finalizar a gravação");

    println!("\n✓ {}", report.recording.path.display());
    println!(
        "  duração {:.2}s | {} Hz x{} | mic {} frames | sistema {} frames",
        report.recording.duration_ms() as f64 / 1000.0,
        report.recording.sample_rate_hz,
        report.recording.channels,
        report.mic_frames_received,
        report.system_frames_received
    );
    println!(
        "  descartados (backpressure): {} | alinhamento: {} frames | lacunas preenchidas: {} ms | alertas TCC: {:?}",
        report.dropped_frames, report.padded_frames, report.gap_filled_ms, report.silence_alerts
    );
    println!("  Ouça com: open \"{}\"", report.recording.path.display());

    fn uuid_like() -> kage_core_bus::SessionId {
        kage_core_bus::SessionId::from_u128(std::process::id() as u128)
    }
}

#[cfg(not(all(target_os = "macos", feature = "macos-process-tap")))]
fn main() {
    eprintln!("Requer macOS e `--features macos-process-tap`.");
}
