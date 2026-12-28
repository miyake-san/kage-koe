//! `kage-core record`: interface de terminal sobre `kage_core_cli::recording` (macOS).
//!
//! Captura com o Process Tap, transcreve com Apple Speech (uma fala por vez) e salva a sessão no
//! workspace. Ctrl+C (ou `--duration`) encerra com limpeza; um segundo Ctrl+C sai na hora, e o
//! `kage-core doctor` recupera o que ficou para trás.

use std::error::Error;
use std::io::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kage_core_audio::macos::MacProcessTapBackend;
use kage_core_audio::{BackendEvent, BackendEventSink, CaptureConfig};
use kage_core_bus::{AudioChannelSource, CaptureMode, CoreEvent, EventBus, SessionMetadata};
use kage_core_cli::bleed::BleedGateConfig;
use kage_core_cli::config::{CoreConfig, VadPaths};
use kage_core_cli::live;
use kage_core_cli::recording::{
    self, ActiveRecording, ChannelLanguages, Pumped, RecordingRequest, Transcription,
};
use kage_core_cli::stream_notice;
use kage_core_storage::{SessionStore, SqliteSessionStore};
use kage_core_vad::{VadConfig, VoiceActivityDetector};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::broadcast::error::TryRecvError;

use crate::RecordArgs;

/// Transcrição ao vivo montada: o VAD em uso e o backend do Apple Speech de cada canal.
struct LiveStt {
    transcription: Transcription,
    vad_name: &'static str,
    backends: live::ChannelBackends,
}

/// Monta a transcrição ao vivo, ou explica por que ela ficou desligada (o áudio grava assim mesmo).
fn transcription(
    mode: CaptureMode,
    languages: &ChannelLanguages,
    bleed_gate: Option<BleedGateConfig>,
    vad_paths: Option<&VadPaths>,
) -> Result<LiveStt, String> {
    let channels = recording::channels_for(mode);
    // Cada idioma usado (mic e, no dual-track, o do sistema) precisa de um backend pronto.
    live::ensure_speech_ready_for(languages, channels)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let (recognizer, backends) =
        live::apple_sequential_with_backends(languages, channels, true, tx)
            .map_err(|e| format!("Apple Speech: {e}"))?;
    let vad = VadConfig::meeting_default();
    let mut vad_name = "";
    let detectors = channels
        .iter()
        .map(|&ch| {
            let (detector, name) = live::make_vad(&vad, vad_paths);
            vad_name = name;
            let detector: Box<dyn VoiceActivityDetector> = Box::new(detector);
            (ch, detector)
        })
        .collect();
    Ok(LiveStt {
        transcription: Transcription {
            recognizer,
            events: rx,
            vad,
            detectors,
            bleed_gate,
        },
        vad_name,
        backends,
    })
}

/// `{"mic": "analyzer", "remote": "legacy"}` para a saída `--json`.
fn backends_json(backends: &live::ChannelBackends) -> serde_json::Value {
    backends
        .iter()
        .map(|(ch, b)| {
            let key = match ch {
                AudioChannelSource::LocalMic => "mic",
                AudioChannelSource::SystemAudio => "remote",
                AudioChannelSource::Mixed => "mixed",
            };
            (key.to_string(), serde_json::Value::from(b.as_str()))
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Avisos da análise (VAD/STT) para o resumo final: desligada (pânico do sink ou prazo do fim
/// estourado) ou trechos descartados porque o sink não acompanhou. Nos dois casos o áudio em
/// disco está completo; só a transcrição ao vivo perdeu trechos.
fn analysis_notes(disabled: Option<&str>, dropped_ms: u64) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(reason) = disabled {
        notes.push(format!("análise desligada: {reason}"));
    }
    if dropped_ms > 0 {
        notes.push(format!(
            "análise descartada: {dropped_ms} ms (o áudio em disco está completo)"
        ));
    }
    notes
}

/// Os mesmos dados para o `--json` (`null` quando não houve ingestão).
fn analysis_json(
    disabled: Option<&str>,
    dropped_ms: Option<u64>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut fields = serde_json::Map::new();
    fields.insert("analysis_disabled".into(), disabled.into());
    fields.insert("analysis_dropped_ms".into(), dropped_ms.into());
    fields
}

/// Apaga a linha de status. O flush importa: avisos vão para o stderr, que não tem buffer, e
/// sairiam grudados na linha de status ainda pendente no stdout.
fn clear_line() {
    print!("\x1b[2K\r");
    let _ = std::io::stdout().flush();
}

/// Legenda parcial da fala em andamento (canal, texto), mostrada na linha de status.
type Caption = Option<(AudioChannelSource, String)>;

fn show(p: &Pumped, quiet: bool, caption: &mut Caption) {
    if quiet {
        return;
    }
    if let Some((channel, text)) = p.partials.last() {
        *caption = Some((*channel, text.clone()));
    }
    for s in &p.segments {
        // A frase final substitui a legenda parcial do mesmo canal.
        if caption.as_ref().is_some_and(|(c, _)| *c == s.channel) {
            *caption = None;
        }
        clear_line();
        println!(
            "[{}] {}: {}",
            live::clock(s.start_ms),
            live::label(s.channel),
            s.text.trim()
        );
    }
    for (channel, text) in &p.provider_errors {
        clear_line();
        println!("  ⚠ {} {text}", live::label(*channel));
    }
    if let Some(e) = &p.storage_error {
        clear_line();
        eprintln!("  ⚠ índice: {e} (as frases serão gravadas de novo)");
    }
    let _ = std::io::stdout().flush();
}

/// Aviso de troca de dispositivo: entrada (o mic gravado) ou saída do sistema.
fn device_switch_line(channel: AudioChannelSource, device_name: &str) -> String {
    match channel {
        AudioChannelSource::LocalMic => format!("🎙 mic: {device_name}"),
        AudioChannelSource::SystemAudio | AudioChannelSource::Mixed => {
            format!("🔁 saída do sistema: {device_name}")
        }
    }
}

/// Problema com o microfone (falha ao abrir, ou volta ao anterior), em texto para o usuário.
/// `None` para os outros eventos, que seguem como diagnóstico.
fn mic_problem_line(ev: &BackendEvent) -> Option<String> {
    match ev {
        BackendEvent::DeviceDisconnected {
            channel: AudioChannelSource::LocalMic,
            detail,
        } => Some(format!("⚠ mic: {detail}")),
        _ => None,
    }
}

fn show_bus(events: &mut tokio::sync::broadcast::Receiver<CoreEvent>, quiet: bool) {
    loop {
        match events.try_recv() {
            Ok(CoreEvent::AudioSilenceWarning { message, .. }) if !quiet => {
                clear_line();
                eprintln!("⚠ {message}");
            }
            Ok(CoreEvent::AudioDeviceSwitched {
                channel,
                device_name,
                ..
            }) if !quiet => {
                clear_line();
                eprintln!("{}", device_switch_line(channel, &device_name));
            }
            Ok(CoreEvent::AudioAnalysisDisabled { reason, .. }) if !quiet => {
                clear_line();
                eprintln!("⚠ análise desligada: {reason}\n  O áudio continua gravando.");
            }
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(_) => break,
        }
    }
}

fn status_line(rec: &ActiveRecording, elapsed: Duration, caption: &Caption) {
    let clock = format!("⏺ {}", live::clock(elapsed.as_millis() as u64));
    if let Some((channel, text)) = caption {
        let prefix = format!("{clock}  {}: ", live::label(*channel));
        let room = live::terminal_width().saturating_sub(prefix.chars().count() + 1);
        clear_line();
        print!("{prefix}{}", live::tail(text, room));
        let _ = std::io::stdout().flush();
        return;
    }
    let activity = rec.activity();
    let speaking: Vec<&str> = [
        AudioChannelSource::LocalMic,
        AudioChannelSource::SystemAudio,
    ]
    .into_iter()
    .filter(|&c| activity.is_speaking(c))
    .map(live::label)
    .collect();
    clear_line();
    print!("{clock}");
    if !speaking.is_empty() {
        print!("  ● {} falando…", speaking.join(" + "));
    }
    let _ = std::io::stdout().flush();
}

pub async fn run(
    store: SqliteSessionStore,
    args: RecordArgs,
    config: CoreConfig,
    json: bool,
) -> Result<(), Box<dyn Error>> {
    let mode = if args.mic_only {
        CaptureMode::MicOnly
    } else {
        CaptureMode::MeetingDualTrack
    };
    let languages = config.languages();
    let bleed_gate = BleedGateConfig::from_flags(!config.bleed_gate.value, args.bleed_ratio)?;
    let stt = if args.no_transcribe {
        None
    } else {
        match transcription(mode, &languages, bleed_gate, config.vad_paths().as_ref()) {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("⚠ transcrição desligada: {e}\n  O áudio será gravado mesmo assim.");
                None
            }
        }
    };
    let vad_name = stt.as_ref().map(|s| s.vad_name);
    // Backend do Apple Speech por canal (vazio sem transcrição).
    let backends = stt.as_ref().map(|s| s.backends.clone()).unwrap_or_default();

    // O áudio do sistema ocioso reconstrói o tap em sequência: só a 1ª reconstrução aparece,
    // depois uma linha "ocioso" (ver `stream_notice`). O bus recebe todos os eventos antes daqui.
    let notices = Mutex::new(stream_notice::SystemStallNotice::default());
    let backend_events: BackendEventSink = Arc::new(move |ev: BackendEvent| {
        let line = notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .render(&ev, Instant::now(), "[captura]");
        // Trocas de dispositivo chegam pelo barramento; o resto é diagnóstico.
        if json || matches!(ev, BackendEvent::DeviceSwitched { .. }) {
            return;
        }
        if let Some(line) = mic_problem_line(&ev).or(line) {
            eprint!("\x1b[2K\r");
            eprintln!("{line}");
        }
    });
    let request = RecordingRequest {
        session_id: uuid::Uuid::new_v4(),
        metadata: SessionMetadata {
            title: args.title.clone(),
            tags: args.tags.clone(),
            language_hint: Some(languages.session_hint(recording::channels_for(mode))),
            ..SessionMetadata::default()
        },
        capture: CaptureConfig {
            mode,
            target_process_pids: args.pids.clone(),
            mic_device: config.mic_device.value.clone(),
            ..CaptureConfig::default()
        },
        backend_events: Some(backend_events),
    };

    let bus = EventBus::new(256);
    let mut events = bus.subscribe();
    let store: Arc<dyn SessionStore> = Arc::new(store);
    // Sinais antes da captura: um Ctrl+C logo no início também encerra com limpeza.
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    // Os mesmos idiomas das sessões do reconhecedor: cada segmento leva o locale do seu canal.
    let mut rec = recording::start_with_languages(
        store,
        bus,
        Box::new(MacProcessTapBackend::new()),
        request,
        stt.map(|s| s.transcription),
        languages.clone(),
    )
    .await?;

    if !json {
        let engine = live::describe_backends(&backends);
        let what = match (mode, vad_name) {
            (_, None) => "só áudio".to_string(),
            (CaptureMode::MicOnly, Some(vad)) => {
                format!("mic, {}, {engine}, VAD {vad}", languages.mic)
            }
            (CaptureMode::MeetingDualTrack, Some(vad)) => {
                let langs = if languages.mic == languages.remote {
                    languages.mic.clone()
                } else {
                    format!("Você {} · Remoto {}", languages.mic, languages.remote)
                };
                let gate = if rec.is_bleed_gated() {
                    "bleed gate ligado"
                } else {
                    "bleed gate desligado"
                };
                format!("Você + Remoto, {langs}, {engine}, VAD {vad}, {gate}")
            }
        };
        println!(
            "Gravando ({what}) em {}\nCtrl+C para encerrar.\n",
            rec.session_dir.display()
        );
    }

    let started = Instant::now();
    let deadline = args.duration.map(|s| started + Duration::from_secs(s));
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    let mut caption: Caption = None;
    loop {
        tokio::select! {
            _ = sigint.recv() => break,
            _ = sigterm.recv() => break,
            _ = tick.tick() => {
                let p = rec.pump().await;
                show(&p, json, &mut caption);
                show_bus(&mut events, json);
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    break;
                }
                if !json {
                    status_line(&rec, started.elapsed(), &caption);
                }
            }
        }
    }

    // Segundo Ctrl+C: sai na hora. O áudio já está em disco; o doctor fecha a sessão.
    tokio::spawn(async move {
        sigint.recv().await;
        eprintln!("\n✗ interrompido. Rode `kage-core doctor` para fechar a sessão.");
        std::process::exit(130);
    });
    if !json {
        clear_line();
        print!("  … encerrando: fechando o áudio e terminando as últimas frases");
        let _ = std::io::stdout().flush();
    }
    let outcome = rec.stop(|p| show(p, json, &mut caption)).await?;
    show_bus(&mut events, json);

    let f = &outcome.finalized;
    let audio_secs = outcome
        .ingest
        .as_ref()
        .map(|i| i.recording.duration_ms() as f64 / 1000.0);
    let analysis_disabled = outcome
        .ingest
        .as_ref()
        .and_then(|i| i.analysis_disabled.as_deref());
    let analysis_dropped_ms = outcome.ingest.as_ref().map(|i| i.analysis_dropped_ms);
    if json {
        let mut doc = serde_json::json!({
            "session_id": f.session_id,
            "session_dir": f.session_dir,
            "status": f.status.as_str(),
            "audio_path": f.audio_path,
            "audio_seconds": audio_secs,
            "transcript_txt_path": f.transcript_txt_path,
            "transcript_json_path": f.transcript_json_path,
            "segments": outcome.segments_saved,
            "languages": { "mic": languages.mic, "remote": languages.remote },
            "stt_backends": (!backends.is_empty()).then(|| backends_json(&backends)),
            "bleed_gate": outcome.bleed_discarded.map(|n| serde_json::json!({
                "discarded": n,
                "ratio_threshold": bleed_gate.map(|g| g.ratio_threshold),
            })),
            "stt": outcome.stt.map(|s| serde_json::json!({
                "submitted": s.submitted,
                "finals": s.finals,
                "live": s.live,
                "timeouts": s.timeouts,
                "provider_errors": s.provider_errors,
            })),
            "dropped_frames": outcome.ingest.as_ref().map(|i| i.dropped_frames),
            "warnings": outcome.warnings,
        });
        if let Some(fields) = doc.as_object_mut() {
            fields.extend(analysis_json(analysis_disabled, analysis_dropped_ms));
        }
        println!("{}", serde_json::to_string_pretty(&doc)?);
        return Ok(());
    }

    clear_line();
    println!("\n✓ Sessão salva em {}", f.session_dir.display());
    if let Some(audio) = &f.audio_path {
        println!(
            "  áudio: {} ({:.1}s)",
            audio.display(),
            audio_secs.unwrap_or_default()
        );
    }
    if let Some(stats) = outcome.stt {
        let activity = outcome
            .utterances
            .iter()
            .map(|(c, n)| format!("{} {n}", live::label(*c)))
            .collect::<Vec<_>>()
            .join(" · ");
        println!(
            "  transcrição: {} ({} frases) | falas {activity} | reconhecidas {} de {}, {} ao vivo (sem resultado no prazo: {}, erros: {})",
            f.transcript_txt_path.display(),
            outcome.segments_saved,
            stats.finals,
            stats.submitted,
            stats.live,
            stats.timeouts,
            stats.provider_errors
        );
    }
    if let Some(n) = outcome.bleed_discarded {
        println!("  bleed gate: {n} falas do mic descartadas (eco do alto-falante)");
    }
    if let Some(i) = &outcome.ingest {
        if i.dropped_frames > 0 || i.gap_filled_ms > 0 {
            println!(
                "  captura: {} frames descartados, {} ms de lacunas preenchidas com silêncio",
                i.dropped_frames, i.gap_filled_ms
            );
        }
    }
    for note in analysis_notes(analysis_disabled, analysis_dropped_ms.unwrap_or(0)) {
        println!("  ⚠ {note}");
    }
    for w in &outcome.warnings {
        println!("  ⚠ {w}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_switch_tells_input_from_output() {
        assert_eq!(
            device_switch_line(AudioChannelSource::LocalMic, "WH-1000XM5"),
            "🎙 mic: WH-1000XM5"
        );
        assert_eq!(
            device_switch_line(AudioChannelSource::SystemAudio, "WH-1000XM5"),
            "🔁 saída do sistema: WH-1000XM5"
        );
    }

    #[test]
    fn mic_fallback_is_a_plain_warning_and_other_events_stay_diagnostic() {
        let lost = |channel| BackendEvent::DeviceDisconnected {
            channel,
            detail: "falha ao iniciar WH-1000XM5; a gravação segue com MacBook Pro".into(),
        };
        assert_eq!(
            mic_problem_line(&lost(AudioChannelSource::LocalMic)).as_deref(),
            Some("⚠ mic: falha ao iniciar WH-1000XM5; a gravação segue com MacBook Pro")
        );
        assert!(mic_problem_line(&lost(AudioChannelSource::SystemAudio)).is_none());
        assert!(mic_problem_line(&BackendEvent::TargetProcessExited { pid: 1 }).is_none());
    }

    #[test]
    fn analysis_notes_show_disabled_reason_and_dropped_ms() {
        assert!(analysis_notes(None, 0).is_empty());
        let notes = analysis_notes(Some("pânico no AnalysisSink::on_audio"), 1_250);
        assert_eq!(
            notes,
            vec![
                "análise desligada: pânico no AnalysisSink::on_audio".to_string(),
                "análise descartada: 1250 ms (o áudio em disco está completo)".to_string(),
            ]
        );
        assert_eq!(analysis_notes(None, 40).len(), 1);
    }

    #[test]
    fn analysis_json_carries_reason_and_dropped_ms() {
        let fields = analysis_json(Some("prazo estourado"), Some(300));
        assert_eq!(fields["analysis_disabled"], "prazo estourado");
        assert_eq!(fields["analysis_dropped_ms"], 300);

        let clean = analysis_json(None, Some(0));
        assert!(clean["analysis_disabled"].is_null());
        assert_eq!(clean["analysis_dropped_ms"], 0);
        assert!(analysis_json(None, None)["analysis_dropped_ms"].is_null());
    }
}
