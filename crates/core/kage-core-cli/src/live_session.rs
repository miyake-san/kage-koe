//! Montagem real de uma sessão no macOS: Process Tap, Apple Speech e VAD.
//!
//! O `kage-core record` usa [`live_transcription`]; o app passa [`mac_session_planner`] ao
//! [`crate::session_actor`]. Disponível com a feature `macos-live`.

use std::sync::Arc;

use kage_core_audio::macos::MacProcessTapBackend;
use kage_core_audio::CaptureConfig;
use kage_core_bus::CaptureMode;
use kage_core_storage::WorkspacePaths;
use kage_core_vad::{VadConfig, VoiceActivityDetector};

use crate::bleed::{BleedGateConfig, DEFAULT_RATIO};
use crate::config::{self, Overrides, VadPaths};
use crate::live;
use crate::recording::{channels_for, ChannelLanguages, Transcription};
use crate::session_actor::{
    PreparedTranscription, SessionPlan, SessionPlanner, DEFAULT_TRANSCRIPTION_TIMEOUT,
};

/// Transcrição ao vivo montada: o VAD em uso e o backend do Apple Speech de cada canal.
pub struct LiveStt {
    pub transcription: Transcription,
    pub vad_name: &'static str,
    pub backends: live::ChannelBackends,
    /// Avisos para mostrar ao usuário (o Silero não abriu).
    pub warnings: Vec<String>,
}

/// Monta a transcrição ao vivo, ou explica por que ela ficou desligada (o áudio grava assim mesmo).
///
/// **Bloqueia** enquanto o macOS espera a resposta ao pedido de permissão (até 5 min): não chame
/// numa thread async nem na main thread de um app.
pub fn live_transcription(
    mode: CaptureMode,
    languages: &ChannelLanguages,
    bleed_gate: Option<BleedGateConfig>,
    vad_paths: Option<&VadPaths>,
) -> Result<LiveStt, String> {
    let channels = channels_for(mode);
    // Cada idioma usado (mic e, no dual-track, o do sistema) precisa de um backend pronto.
    live::ensure_speech_ready_for(languages, channels)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let (recognizer, backends) =
        live::apple_sequential_with_backends(languages, channels, true, tx)
            .map_err(|e| format!("Apple Speech: {e}"))?;
    let vad = VadConfig::meeting_default();
    let mut vad_name = "";
    let mut warnings = Vec::new();
    let detectors = channels
        .iter()
        .map(|&ch| {
            let opened = live::open_vad(&vad, vad_paths);
            vad_name = opened.name;
            // Um detector por canal: o mesmo aviso só uma vez.
            warnings.extend(opened.warning.filter(|w| !warnings.contains(w)));
            let detector: Box<dyn VoiceActivityDetector> = Box::new(opened.detector);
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
        warnings,
    })
}

/// O que o app passa ao [`crate::session_actor::spawn`]. O `config.toml` é relido a cada sessão.
///
/// O `language_hint` da sessão (o idioma do calendário, ADR-0008) vale para os dois canais e vence
/// a configuração.
pub fn mac_session_planner(paths: WorkspacePaths) -> SessionPlanner {
    Arc::new(move |mode, metadata| {
        let mut warnings = Vec::new();
        let hint = metadata.language_hint.as_deref().and_then(|raw| {
            let locale = config::parse_locale(raw);
            if locale.is_none() {
                warnings.push(
                    "o idioma pedido para a sessão não é BCP-47 (ex.: pt-BR); usando o da \
                     configuração"
                        .to_string(),
                );
            }
            locale
        });
        let config = config::load(
            &paths,
            &Overrides {
                language: hint.clone(),
                language_remote: hint,
                ..Overrides::default()
            },
        );
        warnings.extend(config.warnings.iter().cloned());

        let languages = config.languages();
        let bleed_gate = BleedGateConfig::from_flags(!config.bleed_gate.value, DEFAULT_RATIO)?;
        let vad_paths = config.vad_paths();
        let stt_languages = languages.clone();
        Ok(SessionPlan {
            backend: Box::new(MacProcessTapBackend::new()),
            capture: CaptureConfig {
                mic_device: config.mic_device.value,
                ..CaptureConfig::default()
            },
            languages,
            transcription: Some(Box::new(move || {
                live_transcription(mode, &stt_languages, bleed_gate, vad_paths.as_ref()).map(
                    |stt| PreparedTranscription {
                        transcription: stt.transcription,
                        warnings: stt.warnings,
                    },
                )
            })),
            transcription_timeout: DEFAULT_TRANSCRIPTION_TIMEOUT,
            warnings,
        })
    })
}
