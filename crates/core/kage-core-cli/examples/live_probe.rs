//! Probe manual da transcrição ao vivo: Process Tap + mic → VAD por canal → Apple Speech on-device.
//!
//! ```bash
//! cargo run -p kage-core-cli --features macos-live --example live_probe -- 60 [pt-BR] [auto|default|<UID>]
//! ```
//! - Mostra a legenda parcial enquanto alguém fala e imprime cada frase final como
//!   `[mm:ss] Você: …` (microfone) ou `[mm:ss] Remoto: …` (áudio do sistema).
//! - Grava `audio.wav` (dual-track) e `transcript.txt` numa pasta temporária.
//! - VAD: Silero se `KAGE_SILERO_MODEL` e `ORT_DYLIB_PATH` estiverem definidos
//!   (`scripts/fetch-vad-assets.sh`); senão, VAD de energia.
//! - Na primeira execução o macOS pede a permissão de Reconhecimento de Fala.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kage_core_audio::macos::MacProcessTapBackend;
use kage_core_audio::{
    pcm_ring, AnalysisSink, AudioCaptureBackend, AudioIngestWorker, BackendEvent, BackendEventSink,
    CaptureConfig, CaptureSinks, IngestConfig, IngestInputs, MicDeviceSelection,
    DEFAULT_RING_PACKETS,
};
use kage_core_bus::{AudioChannelSource, CaptureMode, SessionId};
use kage_core_stt::apple::{self, AppleSpeechSession, LocaleStatus, SpeechAuthorization};
use kage_core_stt::{LiveTranscriber, SttStreamEvent};
use kage_core_vad::silero::{init_runtime, SileroOnnxVad};
use kage_core_vad::{
    EnergyVad, SpeechSegmenter, VadConfig, VadDecision, VadError, VoiceActivityDetector,
};

/// Silero quando disponível; energia como fallback.
enum AnyVad {
    Energy(EnergyVad),
    Silero(Box<SileroOnnxVad>),
}

impl VoiceActivityDetector for AnyVad {
    fn process_frame(&mut self, pcm: &[f32]) -> Result<VadDecision, VadError> {
        match self {
            Self::Energy(v) => v.process_frame(pcm),
            Self::Silero(v) => v.process_frame(pcm),
        }
    }
    fn reset(&mut self) {
        match self {
            Self::Energy(v) => v.reset(),
            Self::Silero(v) => v.reset(),
        }
    }
}

fn make_vad(config: &VadConfig) -> (AnyVad, &'static str) {
    let model = std::env::var_os("KAGE_SILERO_MODEL").map(PathBuf::from);
    let dylib = std::env::var_os("ORT_DYLIB_PATH").map(PathBuf::from);
    if let (Some(model), Some(dylib)) = (model, dylib) {
        let silero =
            init_runtime(&dylib).and_then(|_| SileroOnnxVad::open(&model, config.speech_threshold));
        match silero {
            Ok(v) => return (AnyVad::Silero(Box::new(v)), "Silero v5"),
            Err(e) => eprintln!("⚠ Silero indisponível ({e}); usando VAD de energia"),
        }
    }
    (
        AnyVad::Energy(EnergyVad::new(config.window_samples)),
        "energia",
    )
}

type Transcriber = LiveTranscriber<AnyVad, AppleSpeechSession>;

/// Recebe o áudio de análise (16 kHz mono por canal) da ingestão e alimenta os transcritores.
struct LiveSink {
    mic: Arc<Mutex<Transcriber>>,
    system: Arc<Mutex<Transcriber>>,
    levels: Arc<Mutex<Levels>>,
}

/// Pico de energia por canal (diagnóstico: o áudio do sistema chegou ao reconhecedor?).
#[derive(Default)]
struct Levels {
    mic_peak_db: Option<f32>,
    system_peak_db: Option<f32>,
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
        let target = if channel == AudioChannelSource::LocalMic {
            &self.mic
        } else {
            &self.system
        };
        if let Ok(mut t) = target.lock() {
            if let Err(e) = t.push(samples) {
                eprintln!("⚠ VAD: {e}");
            }
        }
    }
}

fn label(channel: AudioChannelSource) -> &'static str {
    if channel == AudioChannelSource::LocalMic {
        "Você"
    } else {
        "Remoto"
    }
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// Imprime parciais numa linha que se sobrescreve e finais em linhas próprias.
fn drain(rx: &Receiver<SttStreamEvent>, finals: &mut Vec<SttStreamEvent>) {
    while let Ok(ev) = rx.try_recv() {
        let text = ev.text.trim();
        if ev.is_final {
            if !text.is_empty() {
                print!("\x1b[2K\r");
                println!("[{}] {}: {}", clock(ev.start_ms), label(ev.channel), text);
                finals.push(ev);
            }
        } else if !text.is_empty() {
            let tail: String = text
                .chars()
                .rev()
                .take(90)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            print!("\x1b[2K\r  … {}: {}", label(ev.channel), tail);
        }
        let _ = std::io::stdout().flush();
    }
}

fn write_transcript(path: &Path, finals: &mut [SttStreamEvent]) -> std::io::Result<()> {
    finals.sort_by_key(|e| (e.start_ms, e.utterance_id));
    let body: String = finals
        .iter()
        .map(|e| {
            format!(
                "[{}] {}: {}\n",
                clock(e.start_ms),
                label(e.channel),
                e.text.trim()
            )
        })
        .collect();
    std::fs::write(path, body)
}

fn main() {
    // O TCC exige as descrições de uso no Info.plist do processo responsável; sem isto ele seria o
    // terminal (que não declara Reconhecimento de Fala) e o macOS mataria o probe. Ver src/tcc.rs.
    if kage_core_cli::tcc::ensure_responsible_or_exit()
        == kage_core_cli::tcc::Responsibility::Unavailable
    {
        eprintln!(
            "⚠ Não foi possível tornar o probe o processo responsável no TCC; se o macOS encerrar o \
             processo ao pedir permissão, rode a partir de um app que declare as descrições de uso."
        );
    }
    let mut args = std::env::args().skip(1);
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(60);
    let locale = args.next().unwrap_or_else(|| "pt-BR".to_string());
    let mic_device: MicDeviceSelection =
        args.next().map(|s| s.parse().unwrap()).unwrap_or_default();

    // 1. Permissão de Reconhecimento de Fala (o prompt do macOS aparece só na primeira vez).
    let mut auth = apple::authorization_status();
    if auth == SpeechAuthorization::NotDetermined {
        println!("Pedindo permissão de Reconhecimento de Fala ao macOS…");
        auth = std::thread::spawn(apple::request_authorization)
            .join()
            .unwrap_or(auth);
    }
    if auth != SpeechAuthorization::Authorized {
        eprintln!(
            "✗ Reconhecimento de Fala: {auth:?}. Libere em Ajustes › Privacidade e Segurança › \
             Reconhecimento de Fala (para o Terminal) e rode de novo."
        );
        std::process::exit(1);
    }
    match apple::check_locale(&locale) {
        LocaleStatus::Ready => {}
        LocaleStatus::NeedsDownload => {
            eprintln!(
                "✗ {locale}: o modelo on-device não está instalado. Em Ajustes › Teclado › Ditado, \
                 ative o Ditado e adicione o idioma {locale}; espere o download e rode de novo."
            );
            std::process::exit(1);
        }
        other => {
            eprintln!("✗ {locale}: {other:?}");
            std::process::exit(1);
        }
    }

    // 2. Transcritores (um por canal), cada um com seu VAD e sua sessão Apple Speech.
    let session_id = SessionId::from_u128(u128::from(std::process::id()));
    let config = VadConfig::meeting_default();
    let (tx, rx) = channel::<SttStreamEvent>();
    let mut vad_name = "";
    let mut make = |channel: AudioChannelSource| -> Arc<Mutex<Transcriber>> {
        let (vad, name) = make_vad(&config);
        vad_name = name;
        let session = AppleSpeechSession::new(&locale, channel, &[], true, tx.clone())
            .unwrap_or_else(|e| panic!("Apple Speech ({channel:?}): {e}"));
        let seg = SpeechSegmenter::new(vad, config, session_id, channel);
        Arc::new(Mutex::new(LiveTranscriber::new(seg, session)))
    };
    let mic = make(AudioChannelSource::LocalMic);
    let system = make(AudioChannelSource::SystemAudio);

    // 3. Captura + ingestão (disco primeiro), com o áudio de análise indo para os transcritores.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let dir = std::env::temp_dir().join(format!("kage-live-probe-{stamp}"));
    let (mic_p, mic_c) = pcm_ring(DEFAULT_RING_PACKETS);
    let (sys_p, sys_c) = pcm_ring(DEFAULT_RING_PACKETS);
    let levels = Arc::new(Mutex::new(Levels::default()));
    let sink = LiveSink {
        mic: Arc::clone(&mic),
        system: Arc::clone(&system),
        levels: Arc::clone(&levels),
    };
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
    let on_event: BackendEventSink = Arc::new(|ev: BackendEvent| match ev {
        BackendEvent::DeviceSwitched {
            channel: AudioChannelSource::LocalMic,
            device_name,
            ..
        } => {
            eprintln!("\x1b[2K\r🎙 microfone: {device_name}")
        }
        other => eprintln!("\x1b[2K\r[backend] {other:?}"),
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
                events: Some(on_event),
            },
        )
        .expect("falha ao iniciar a captura");

    println!("Transcrevendo ao vivo por {secs}s ({locale}, VAD: {vad_name}). Fale e toque algum áudio…\n");
    let mut finals = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        drain(&rx, &mut finals);
    }

    // 4. Encerramento: para a captura, fecha as falas abertas e espera os finais chegarem.
    backend.stop().expect("falha ao parar a captura");
    let report = worker.stop().expect("falha ao finalizar a gravação");
    mic.lock().unwrap().finish();
    system.lock().unwrap().finish();
    let grace = Instant::now() + Duration::from_secs(3);
    while Instant::now() < grace {
        std::thread::sleep(Duration::from_millis(100));
        drain(&rx, &mut finals);
    }
    print!("\x1b[2K\r");

    let transcript = dir.join("transcript.txt");
    if let Err(e) = write_transcript(&transcript, &mut finals) {
        eprintln!("⚠ transcript.txt: {e}");
    }
    let (m, s) = (mic.lock().unwrap().stats(), system.lock().unwrap().stats());
    println!(
        "\n✓ {} frases finais | falas detectadas: Você {} · Remoto {}",
        finals.len(),
        m.utterances,
        s.utterances
    );
    if let Ok(l) = levels.lock() {
        println!(
            "  nível máximo: Você {} · Remoto {}",
            fmt_level(l.mic_peak_db),
            fmt_level(l.system_peak_db)
        );
        if s.utterances == 0 && l.system_peak_db.is_none_or(|db| db < -60.0) {
            println!(
                "  (nada tocou no áudio do sistema: abra um vídeo para testar o canal Remoto)"
            );
        }
    }
    if m.provider_errors + s.provider_errors > 0 {
        println!(
            "  ⚠ erros do Apple Speech: {} (último: {:?})",
            m.provider_errors + s.provider_errors,
            mic.lock()
                .unwrap()
                .last_error()
                .or(system.lock().unwrap().last_error())
                .map(ToString::to_string)
        );
    }
    println!(
        "  áudio: {} ({:.1}s)",
        report.recording.path.display(),
        report.recording.duration_ms() as f64 / 1000.0
    );
    println!("  transcrição: {}", transcript.display());
}
