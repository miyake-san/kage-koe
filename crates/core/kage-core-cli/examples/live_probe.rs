//! Probe manual da transcrição ao vivo: Process Tap + mic → VAD por canal → fila única → Apple Speech.
//!
//! ```bash
//! cargo run -p kage-core-cli --features macos-live --example live_probe -- 60 [pt-BR] [default|auto|<UID>]
//! ```
//! - Sem o idioma ou o mic, valem os do `config.toml`; o idioma informado vale para os dois canais.
//! - Mostra a legenda parcial (`  Você: …`) enquanto a pessoa fala, quando o reconhecedor está livre,
//!   e imprime cada frase como `[mm:ss] Você: …` (microfone) ou `[mm:ss] Remoto: …` (sistema) logo
//!   depois do fim dela.
//! - Mostra o motor em uso (`SpeechAnalyzer` ou `SFSpeechRecognizer`, por canal se diferirem); a
//!   escolha segue `KAGE_APPLE_SPEECH_BACKEND` (`auto`, `analyzer` ou `legacy`).
//! - Uma tarefa por vez no reconhecedor (`SequentialRecognizer`, "ao vivo quando livre"): o
//!   SFSpeechRecognizer cancelava tarefas concorrentes (erro 301); a fala sobreposta espera a vez.
//! - Grava `audio.wav` (esquerda = mic, direita = sistema) e `transcript.txt` numa pasta
//!   temporária. Para comparar, rode depois o `batch_transcribe` sobre esse `audio.wav`.

use std::io::Write as _;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kage_core_audio::macos::MacProcessTapBackend;
use kage_core_audio::{
    pcm_ring, AnalysisSink, AudioCaptureBackend, AudioIngestWorker, BackendEvent, BackendEventSink,
    CaptureConfig, CaptureSinks, IngestConfig, IngestInputs, DEFAULT_RING_PACKETS,
};
use kage_core_bus::{AudioChannelSource, CaptureMode, SessionId};
use kage_core_cli::config::{self, Overrides};
use kage_core_cli::live::{self, AnyVad};
use kage_core_cli::logging;
use kage_core_cli::stream_notice;
use kage_core_stt::{SequentialRecognizer, SttStreamEvent};
use kage_core_vad::{SegmentEvent, SpeechSegmenter, VadConfig};

/// Pico de energia por canal (diagnóstico: o áudio do sistema chegou ao reconhecedor?).
#[derive(Default)]
struct Levels {
    mic_peak_db: Option<f32>,
    system_peak_db: Option<f32>,
    mic_utterances: u64,
    system_utterances: u64,
}

fn rms_db(samples: &[f32]) -> f32 {
    let mean = samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32;
    10.0 * mean.max(1e-12).log10()
}

fn fmt_level(db: Option<f32>) -> String {
    match db {
        None => "sem áudio".into(),
        Some(db) if db < -60.0 => format!("{db:.0} dBFS (silêncio)"),
        Some(db) => format!("{db:.0} dBFS"),
    }
}

/// Recebe o áudio de análise (16 kHz mono por canal), segmenta e enfileira as falas.
struct LiveSink {
    mic: SpeechSegmenter<AnyVad>,
    system: SpeechSegmenter<AnyVad>,
    recognizer: Arc<SequentialRecognizer>,
    levels: Arc<Mutex<Levels>>,
}

impl LiveSink {
    fn handle(&self, events: Vec<SegmentEvent>, channel: AudioChannelSource) {
        for event in events {
            match event {
                SegmentEvent::Started { start_ms, samples } => {
                    if let Ok(mut l) = self.levels.lock() {
                        if channel == AudioChannelSource::LocalMic {
                            l.mic_utterances += 1;
                        } else {
                            l.system_utterances += 1;
                        }
                    }
                    print!("\x1b[2K\r  ● {} falando…", live::label(channel));
                    let _ = std::io::stdout().flush();
                    self.recognizer.begin(channel, start_ms, samples);
                }
                SegmentEvent::Continued { samples } => self.recognizer.push(channel, samples),
                SegmentEvent::Ended { chunk } => self.recognizer.end(chunk),
            }
        }
    }
}

impl AnalysisSink for LiveSink {
    fn on_audio(&mut self, channel: AudioChannelSource, samples: &[f32], _stream_ms: u64) {
        if let Ok(mut levels) = self.levels.lock() {
            let db = rms_db(samples);
            let slot = if channel == AudioChannelSource::LocalMic {
                &mut levels.mic_peak_db
            } else {
                &mut levels.system_peak_db
            };
            *slot = Some(slot.map_or(db, |p| p.max(db)));
        }
        let segmenter = if channel == AudioChannelSource::LocalMic {
            &mut self.mic
        } else {
            &mut self.system
        };
        match segmenter.push_events(samples) {
            Ok(events) => self.handle(events, channel),
            Err(e) => eprintln!("⚠ VAD: {e}"),
        }
    }
}

impl Drop for LiveSink {
    /// Fim da ingestão: fecha as falas em andamento e as manda para a fila.
    fn drop(&mut self) {
        let (mic, system) = (self.mic.flush_events(), self.system.flush_events());
        self.handle(mic, AudioChannelSource::LocalMic);
        self.handle(system, AudioChannelSource::SystemAudio);
    }
}

fn drain(rx: &Receiver<SttStreamEvent>, finals: &mut Vec<SttStreamEvent>, errors: &mut u64) {
    while let Ok(ev) = rx.try_recv() {
        if !ev.is_final {
            // Legenda parcial da fala em andamento, reescrita no lugar.
            let prefix = format!("  {}: ", live::label(ev.channel));
            let room = live::terminal_width().saturating_sub(prefix.chars().count() + 1);
            print!("\x1b[2K\r{prefix}{}", live::tail(&ev.text, room));
            let _ = std::io::stdout().flush();
            continue;
        }
        if live::is_error(&ev) {
            *errors += 1;
            print!("\x1b[2K\r");
            println!("  ⚠ {} {}", live::label(ev.channel), ev.text);
        } else if kage_core_cli::speech_text::has_speech(&ev.text) {
            print!("\x1b[2K\r");
            println!("{}", live::format_line(&ev));
            finals.push(ev);
        }
        let _ = std::io::stdout().flush();
    }
}

fn main() {
    // O TCC exige as descrições de uso no Info.plist do processo responsável (ver src/tcc.rs).
    if kage_core_cli::tcc::ensure_responsible_or_exit()
        == kage_core_cli::tcc::Responsibility::Unavailable
    {
        eprintln!("⚠ Não foi possível tornar o probe o processo responsável no TCC.");
    }
    let mut args = std::env::args().skip(1);
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(60);
    let locale = args.next();
    let config = config::load(
        &logging::workspace_paths_from_env(),
        &Overrides {
            language: locale.clone(),
            language_remote: locale,
            mic_device: args.next().map(|s| s.parse().unwrap()),
            bleed_gate: None,
        },
    );
    for warning in &config.warnings {
        eprintln!("⚠ {warning}");
    }
    let languages = config.languages();
    let locale = &languages.mic;
    let channels = [
        AudioChannelSource::LocalMic,
        AudioChannelSource::SystemAudio,
    ];

    if let Err(e) = live::ensure_speech_ready_for(&languages, &channels) {
        eprintln!("✗ {e}");
        std::process::exit(1);
    }

    // Fila única de reconhecimento + um segmentador (VAD) por canal.
    let session_id = SessionId::from_u128(u128::from(std::process::id()));
    let vad = VadConfig::meeting_default();
    let (tx, rx) = channel::<SttStreamEvent>();
    // O backend (`SpeechAnalyzer` ou `SFSpeechRecognizer`) depende de KAGE_APPLE_SPEECH_BACKEND,
    // do macOS e dos assets instalados; cada canal informa o que realmente abriu.
    let (recognizer, backends) =
        live::apple_sequential_with_backends(&languages, &channels, true, tx)
            .unwrap_or_else(|e| panic!("Apple Speech: {e}"));
    let engine = live::describe_backends(&backends);
    let recognizer = Arc::new(recognizer);
    let vad_paths = config.vad_paths();
    let (mic_vad, vad_name) = live::make_vad(&vad, vad_paths.as_ref());
    let (sys_vad, _) = live::make_vad(&vad, vad_paths.as_ref());
    let levels = Arc::new(Mutex::new(Levels::default()));
    let sink = LiveSink {
        mic: SpeechSegmenter::new(mic_vad, vad, session_id, AudioChannelSource::LocalMic),
        system: SpeechSegmenter::new(sys_vad, vad, session_id, AudioChannelSource::SystemAudio),
        recognizer: Arc::clone(&recognizer),
        levels: Arc::clone(&levels),
    };

    // Captura + ingestão (disco primeiro).
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let dir = std::env::temp_dir().join(format!("kage-live-probe-{stamp}"));
    let (mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
    let (sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
    let worker = AudioIngestWorker::spawn(
        IngestConfig::new(session_id, dir.clone(), CaptureMode::MeetingDualTrack),
        IngestInputs {
            mic: Some(mic_c),
            system: Some(sys_c),
        },
        Box::new(sink),
        None,
    )
    .expect("falha ao iniciar a ingestão");
    // Sem nada tocando, só a 1ª reconstrução do tap aparece, depois uma linha "ocioso".
    let notices = Mutex::new(stream_notice::SystemStallNotice::default());
    let on_event: BackendEventSink = Arc::new(move |ev: BackendEvent| {
        let line = notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .render(&ev, Instant::now(), "[backend]");
        match ev {
            BackendEvent::DeviceSwitched {
                channel: AudioChannelSource::LocalMic,
                device_name,
                ..
            } => {
                eprintln!("\x1b[2K\r🎙 microfone: {device_name}")
            }
            _ => {
                if let Some(line) = line {
                    eprintln!("\x1b[2K\r{line}");
                }
            }
        }
    });
    let mut backend = MacProcessTapBackend::new();
    backend
        .start(
            &CaptureConfig {
                mic_device: config.mic_device.value.clone(),
                ..CaptureConfig::default()
            },
            CaptureSinks {
                mic: Some(mic_p),
                system: Some(sys_p),
                events: Some(on_event),
            },
        )
        .expect("falha ao iniciar a captura");

    println!("Transcrevendo ao vivo por {secs}s ({}/{}, {engine}, VAD: {vad_name}, ao vivo quando livre). Fale e toque algum áudio…\n", languages.mic, languages.remote);
    let (mut finals, mut errors) = (Vec::new(), 0u64);
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        drain(&rx, &mut finals, &mut errors);
    }

    // Encerramento: para a captura; o Drop do sink fecha as falas abertas; a fila termina o resto.
    backend.stop().expect("falha ao parar a captura");
    let report = worker.stop().expect("falha ao finalizar a gravação");
    print!("\x1b[2K\r  … terminando as últimas frases");
    let _ = std::io::stdout().flush();
    let stats = Arc::try_unwrap(recognizer)
        .map(SequentialRecognizer::finish)
        .unwrap_or_default();
    drain(&rx, &mut finals, &mut errors);
    print!("\x1b[2K\r");

    let transcript = dir.join("transcript.txt");
    if let Err(e) = live::write_transcript(&transcript, &mut finals) {
        eprintln!("⚠ transcript.txt: {e}");
    }
    let l = levels.lock().unwrap();
    println!(
        "\n✓ {} frases | falas detectadas: Você {} · Remoto {} | reconhecidas {} de {}, {} ao vivo (sem resultado no prazo: {}, erros: {})",
        finals.len(),
        l.mic_utterances,
        l.system_utterances,
        stats.finals,
        stats.submitted,
        stats.live,
        stats.timeouts,
        stats.provider_errors.max(errors)
    );
    println!("  motor: {engine}");
    println!(
        "  nível máximo: Você {} · Remoto {}",
        fmt_level(l.mic_peak_db),
        fmt_level(l.system_peak_db)
    );
    println!(
        "  áudio: {} ({:.1}s)",
        report.recording.path.display(),
        report.recording.duration_ms() as f64 / 1000.0
    );
    println!("  transcrição: {}", transcript.display());
    println!(
        "  comparar com o lote: cargo run -p kage-core-cli --features macos-live --example batch_transcribe -- \"{}\" {locale}",
        report.recording.path.display()
    );
}
