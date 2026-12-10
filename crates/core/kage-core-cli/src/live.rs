//! Peças compartilhadas da transcrição no macOS (probes e, depois, `kage-core record`/`transcribe`).
//!
//! Disponível com a feature `macos-live`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};

use kage_core_bus::AudioChannelSource;
use kage_core_router::ProviderFailure;
use kage_core_stt::apple::{self, AppleSpeechSession, LocaleStatus, SpeechAuthorization};
use kage_core_stt::{SequentialRecognizer, SttStreamEvent};
use kage_core_vad::silero::{init_runtime, SileroOnnxVad};
use kage_core_vad::{EnergyVad, VadConfig, VadDecision, VadError, VoiceActivityDetector};

/// Silero quando disponível; energia como fallback.
pub enum AnyVad {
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

static SILERO_WARNING: std::sync::Once = std::sync::Once::new();

/// Silero v5 se `KAGE_SILERO_MODEL` e `ORT_DYLIB_PATH` estiverem definidos; senão, energia.
pub fn make_vad(config: &VadConfig) -> (AnyVad, &'static str) {
    let model = std::env::var_os("KAGE_SILERO_MODEL").map(PathBuf::from);
    let dylib = std::env::var_os("ORT_DYLIB_PATH").map(PathBuf::from);
    if let (Some(model), Some(dylib)) = (model, dylib) {
        match init_runtime(&dylib)
            .and_then(|_| SileroOnnxVad::open(&model, config.speech_threshold))
        {
            Ok(v) => return (AnyVad::Silero(Box::new(v)), "Silero v5"),
            // Um detector por canal: avisa uma vez só.
            Err(e) => SILERO_WARNING
                .call_once(|| eprintln!("⚠ Silero indisponível ({e}); usando VAD de energia")),
        }
    }
    (
        AnyVad::Energy(EnergyVad::new(config.window_samples)),
        "energia",
    )
}

/// Garante a permissão de Reconhecimento de Fala e o modelo on-device do idioma.
/// Chame depois de `tcc::ensure_responsible_or_exit()`.
pub fn ensure_speech_ready(locale: &str) -> Result<(), String> {
    let mut auth = apple::authorization_status();
    if auth == SpeechAuthorization::NotDetermined {
        println!("Pedindo permissão de Reconhecimento de Fala ao macOS…");
        auth = std::thread::spawn(apple::request_authorization)
            .join()
            .unwrap_or(auth);
    }
    if auth != SpeechAuthorization::Authorized {
        return Err(format!(
            "Reconhecimento de Fala: {auth:?}. Libere em Ajustes › Privacidade e Segurança › \
             Reconhecimento de Fala e rode de novo."
        ));
    }
    match apple::check_locale(locale) {
        LocaleStatus::Ready => Ok(()),
        LocaleStatus::NeedsDownload => Err(format!(
            "{locale}: o modelo on-device não está instalado. Em Ajustes › Teclado › Ditado, ative o \
             Ditado e adicione o idioma; espere o download e rode de novo."
        )),
        other => Err(format!("{locale}: {other:?}")),
    }
}

/// Fila única de reconhecimento Apple Speech para os canais pedidos (uma fala por vez: o
/// `SFSpeechRecognizer` cancela tarefas concorrentes no mesmo processo).
pub fn apple_sequential(
    locale: &str,
    channels: &[AudioChannelSource],
    output: Sender<SttStreamEvent>,
) -> Result<SequentialRecognizer, ProviderFailure> {
    let (results_tx, results_rx) = channel();
    let mut sessions = HashMap::new();
    for &ch in channels {
        // Sem parciais: cada fala chega inteira, então só o resultado final importa.
        sessions.insert(
            ch,
            AppleSpeechSession::new(locale, ch, &[], false, results_tx.clone())?,
        );
    }
    Ok(SequentialRecognizer::spawn(sessions, results_rx, output))
}

pub fn label(channel: AudioChannelSource) -> &'static str {
    if channel == AudioChannelSource::LocalMic {
        "Você"
    } else {
        "Remoto"
    }
}

pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// `[mm:ss] Você: texto`, ou um aviso quando o reconhecedor devolveu erro.
pub fn format_line(ev: &SttStreamEvent) -> String {
    format!(
        "[{}] {}: {}",
        clock(ev.start_ms),
        label(ev.channel),
        ev.text.trim()
    )
}

pub fn is_error(ev: &SttStreamEvent) -> bool {
    ev.is_error()
}

/// Grava as frases finais (sem erros nem vazias) em ordem de tempo.
pub fn write_transcript(path: &Path, finals: &mut [SttStreamEvent]) -> std::io::Result<()> {
    finals.sort_by_key(|e| {
        (
            e.start_ms,
            e.channel == AudioChannelSource::SystemAudio,
            e.utterance_id,
        )
    });
    let body: String = finals
        .iter()
        .filter(|e| !is_error(e) && !e.text.trim().is_empty())
        .map(|e| format_line(e) + "\n")
        .collect();
    std::fs::write(path, body)
}
