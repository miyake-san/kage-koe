//! Interface de terminal do `kage-core transcribe` com o Apple Speech (só `macos-live`).
//!
//! Monta o motor real de Apple Speech (`SequentialRecognizer`, `partials = false`) e um detector
//! de VAD por canal (`live::make_vad`: Silero se encontrado, senão energia), e delega a lógica
//! independente de SO para [`super::transcription::transcribe_file`] (arquivo → sessão nova) e
//! [`super::transcription::transcribe_session`] (`--session <id>` → troca o transcript). O
//! `--engine whisper` não passa por aqui: ver [`super::transcription::whisper`].

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use crate::config::VadPaths;
use crate::live;
use crate::recording::ChannelLanguages;
use crate::transcription::{
    self, ChannelVads, EngineInfo, RetranscribeOutcome, SttEngine, SttEvent, TranscribeError,
    TranscribeOutcome,
};
use kage_core_bus::AudioChannelSource;
use kage_core_storage::SessionStore;
use kage_core_stt::{SequentialRecognizer, SttStreamEvent};
use kage_core_vad::{VadConfig, VadSpeechChunk, VoiceActivityDetector};

pub use crate::transcription::{RetranscribeArgs, TranscribeArgs};

/// Id do provedor do Apple Speech nos segmentos.
const APPLE_PROVIDER_ID: &str = "apple-speech";

/// Motor de Apple Speech em lote implementando [`SttEngine`]: enfileira os blocos no
/// `SequentialRecognizer` e, no `finish()`, encerra o worker e drena os eventos finais.
///
/// `partials = false` (cada fala vira um segmento final). Uma fala por vez por processo (a
/// armadilha do `erro 301` é tratada pelo `SequentialRecognizer`).
pub struct AppleBatchStt {
    inner: Mutex<Option<(SequentialRecognizer, Receiver<SttStreamEvent>)>>,
}

impl AppleBatchStt {
    /// O mesmo idioma em todos os canais.
    pub fn new(locale: &str, channels: &[AudioChannelSource]) -> Result<Self, String> {
        Self::with_languages(&ChannelLanguages::uniform(locale), channels)
    }

    /// Cada canal no seu idioma (`--lang` para o mic, `--lang-remote` para o sistema).
    pub fn with_languages(
        languages: &ChannelLanguages,
        channels: &[AudioChannelSource],
    ) -> Result<Self, String> {
        let (tx, rx) = channel();
        let recognizer = live::apple_sequential_by_channel(languages, channels, false, tx)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            inner: Mutex::new(Some((recognizer, rx))),
        })
    }
}

impl SttEngine for AppleBatchStt {
    fn provider_id(&self) -> &'static str {
        APPLE_PROVIDER_ID
    }

    fn submit(&self, chunk: VadSpeechChunk) {
        if let Some((rec, _)) = self.inner.lock().unwrap().as_mut() {
            rec.submit(chunk);
        }
    }

    fn finish(&self) -> Vec<SttEvent> {
        let mut guard = self.inner.lock().unwrap();
        let Some((rec, rx)) = guard.take() else {
            return Vec::new();
        };
        let _stats = rec.finish();
        rx.try_iter()
            .filter(|e| e.is_final && crate::speech_text::has_speech(&e.text) && !e.is_error())
            .map(|e| SttEvent {
                channel: e.channel,
                start_ms: e.start_ms,
                end_ms: e.end_ms,
                text: e.text,
                provider: e.provider,
            })
            .collect()
    }
}

/// Um detector de VAD por canal (Silero com `vad_paths`; senão energia).
pub fn make_vads(sources: &[AudioChannelSource], vad_paths: Option<&VadPaths>) -> ChannelVads {
    let config = VadConfig::meeting_default();
    sources
        .iter()
        .map(|&s| {
            let (vad, _name) = live::make_vad(&config, vad_paths);
            (s, Box::new(vad) as Box<dyn VoiceActivityDetector>)
        })
        .collect()
}

fn apple_info() -> EngineInfo {
    EngineInfo {
        provider: APPLE_PROVIDER_ID.to_string(),
        model: None,
    }
}

/// Confere a permissão e os idiomas e monta o reconhecedor dos canais usados.
fn apple_engine(
    languages: &ChannelLanguages,
    sources: &[AudioChannelSource],
) -> Result<Arc<dyn SttEngine>, TranscribeError> {
    // Só os idiomas dos canais que o arquivo tem.
    live::ensure_speech_ready_for(languages, sources).map_err(TranscribeError::InvalidInput)?;
    Ok(Arc::new(
        AppleBatchStt::with_languages(languages, sources).map_err(TranscribeError::InvalidInput)?,
    ))
}

/// `kage-core transcribe <arquivo>` com o Apple Speech.
pub async fn run(
    store: Arc<dyn SessionStore>,
    args: TranscribeArgs,
    vad_paths: Option<&VadPaths>,
    json: bool,
) -> Result<TranscribeOutcome, TranscribeError> {
    let sources = transcription::channel_sources(&args.input, args.channel)?;
    let engine = apple_engine(&args.languages, &sources)?;
    let vads = make_vads(&sources, vad_paths);
    transcription::transcribe_file(store, args, engine, vads, &apple_info(), json).await
}

/// Retranscreve o áudio final de uma sessão encerrada com o Apple Speech e troca o transcript
/// dela (o anterior fica em `transcript.prev.json`).
pub async fn run_session(
    store: Arc<dyn SessionStore>,
    args: RetranscribeArgs,
    vad_paths: Option<&VadPaths>,
    json: bool,
) -> Result<RetranscribeOutcome, TranscribeError> {
    // Valida a sessão antes de montar o reconhecedor: erro claro e rápido, sem STT.
    let target = transcription::find_session_audio(store.as_ref(), &args.session).await?;
    let sources = transcription::channel_sources(&target.audio_path, args.mono_channel(&target))?;
    let engine = apple_engine(&args.languages, &sources)?;
    let vads = make_vads(&sources, vad_paths);
    transcription::transcribe_session(store, args, &target, engine, vads, &apple_info(), json).await
}

// Alias público usado pelo exemplo `batch_transcribe` (mesma construção do comando).
pub type AppleBatchSttEngine = AppleBatchStt;
