//! Probe manual do pipeline completo: Process Tap + mic → anéis SPSC → ingestão → `audio.wav`.
//!
//! ```bash
//! cargo run -p kage-core-audio --features macos-process-tap --example record_probe -- 10 [default|auto|<UID>]
//! ```
//! Grava N segundos em uma pasta temporária, imprime o relatório e converte para FLAC (mantendo o
//! WAV para comparação). O arquivo é estéreo:
//! canal esquerdo = microfone, canal direito = áudio do sistema. Troque a saída de áudio
//! (alto-falante ↔ AirPods) durante a gravação para testar a reconstrução do Aggregate Device.
//!
//! Microfone: `default` (padrão) segue a entrada padrão do sistema, inclusive se ela mudar durante a
//! gravação (o mic de um fone Bluetooth força o perfil HFP); `auto` evita Bluetooth e virtuais
//! usando o mic embutido; ou passe o UID listado.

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
    let mic_device: MicDeviceSelection = std::env::args()
        .nth(2)
        .map(|s| s.parse().unwrap())
        .unwrap_or_default();

    println!("Microfones disponíveis (★ = escolha do modo auto, · = padrão do sistema):");
    for d in kage_core_audio::macos_ffi::list_input_devices() {
        println!(
            "  {}{} {:<28} {:?} {} Hz x{}  uid={}",
            if d.is_auto_choice { "★" } else { " " },
            if d.is_system_default { "·" } else { " " },
            d.name,
            d.transport,
            d.nominal_sample_rate_hz,
            d.input_channels,
            d.uid
        );
    }
    println!("Seleção: {mic_device:?}\n");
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
            &CaptureConfig {
                mic_device,
                ..CaptureConfig::default()
            },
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
                    channel,
                    device_name,
                    new_sample_rate_hz,
                    ..
                } => {
                    let what = if channel == kage_core_bus::AudioChannelSource::LocalMic {
                        "🎙 microfone em uso"
                    } else {
                        "🔁 saída do sistema"
                    };
                    eprintln!("{what}: {device_name} ({new_sample_rate_hz} Hz)")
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

    // Conversão final para FLAC (mesma rotina do `finalize_session`), mantendo o WAV para comparar.
    let flac = dir.join("audio.flac");
    let started = std::time::Instant::now();
    match kage_core_storage::audio_codec::convert_wav_to_flac(&report.recording.path, &flac) {
        Ok(conv) => println!(
            "\n✓ FLAC verificado amostra a amostra em {:.1}s: {}\n  WAV {:.1} MB → FLAC {:.1} MB ({:.0}% do tamanho)\n  Ouça com: open \"{}\"",
            started.elapsed().as_secs_f64(),
            flac.display(),
            conv.wav_bytes as f64 / 1e6,
            conv.flac_bytes as f64 / 1e6,
            100.0 * conv.flac_bytes as f64 / conv.wav_bytes.max(1) as f64,
            flac.display()
        ),
        Err(e) => eprintln!("\n✗ Falha na conversão FLAC (o WAV foi mantido): {e}"),
    }

    fn uuid_like() -> kage_core_bus::SessionId {
        kage_core_bus::SessionId::from_u128(std::process::id() as u128)
    }
}

#[cfg(not(all(target_os = "macos", feature = "macos-process-tap")))]
fn main() {
    eprintln!("Requer macOS e `--features macos-process-tap`.");
}
