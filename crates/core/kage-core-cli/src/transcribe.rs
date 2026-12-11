//! Interface de terminal do `kage-core transcribe` (só `macos-live`).
//!
//! Monta o motor real de Apple Speech (`SequentialRecognizer`, `partials = false`) e um detector
//! de VAD por canal (`live::make_vad`: Silero se configurado, senão energia), e delega a lógica
//! independente de SO para [`super::transcription::transcribe`].

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use crate::live;
use crate::transcription::{
    self, SttEngine, SttEvent, TranscribeError, TranscribeOutcome, TranscribeRequest,
};
use chrono::Utc;
use kage_core_bus::AudioChannelSource;
use kage_core_storage::SessionStore;
use kage_core_stt::{SequentialRecognizer, SttStreamEvent};
use kage_core_vad::{VadConfig, VadSpeechChunk, VoiceActivityDetector};

/// Motor de Apple Speech em lote implementando [`SttEngine`]: enfileira os blocos no
/// `SequentialRecognizer` e, no `finish()`, encerra o worker e drena os eventos finais.
///
/// `partials = false` (cada fala vira um segmento final). Uma fala por vez por processo (a
/// armadilha do `erro 301` é tratada pelo `SequentialRecognizer`).
pub struct AppleBatchStt {
    inner: Mutex<Option<(SequentialRecognizer, Receiver<SttStreamEvent>)>>,
}

impl AppleBatchStt {
    pub fn new(locale: &str, channels: &[AudioChannelSource]) -> Result<Self, String> {
        let (tx, rx) = channel();
        let recognizer =
            live::apple_sequential(locale, channels, false, tx).map_err(|e| e.to_string())?;
        Ok(Self {
            inner: Mutex::new(Some((recognizer, rx))),
        })
    }
}

impl SttEngine for AppleBatchStt {
    fn provider_id(&self) -> &'static str {
        "apple-speech"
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
            .filter(|e| e.is_final && !e.text.trim().is_empty() && !e.is_error())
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

/// Um detector de VAD por canal (Silero se configurado; senão energia).
pub fn make_vads(
    sources: &[AudioChannelSource],
) -> Vec<(AudioChannelSource, Box<dyn VoiceActivityDetector>)> {
    let config = VadConfig::meeting_default();
    sources
        .iter()
        .map(|&s| {
            let (vad, _name) = live::make_vad(&config);
            (s, Box::new(vad) as Box<dyn VoiceActivityDetector>)
        })
        .collect()
}

pub struct TranscribeArgs {
    pub input: PathBuf,
    pub title: Option<String>,
    pub tags: Vec<String>,
    pub lang: String,
    pub channel: AudioChannelSource,
}

/// Estimativa barata dos canais do arquivo, para montar o motor e os VADs antes de transcrever.
fn channels_of(input: &std::path::Path) -> Result<Vec<AudioChannelSource>, TranscribeError> {
    let decoded = transcription::decode_audio(input)?;
    let (_mode, tracks) = transcription::split_channels(&decoded, AudioChannelSource::SystemAudio);
    Ok(tracks.into_iter().map(|t| t.source).collect())
}

pub async fn run(
    store: Arc<dyn SessionStore>,
    args: TranscribeArgs,
    json: bool,
) -> Result<TranscribeOutcome, TranscribeError> {
    live::ensure_speech_ready(&args.lang).map_err(TranscribeError::InvalidInput)?;

    let sources = channels_of(&args.input)?;
    if sources.is_empty() {
        return Err(TranscribeError::Empty(format!("{}", args.input.display())));
    }
    let engine: Arc<dyn SttEngine> =
        Arc::new(AppleBatchStt::new(&args.lang, &sources).map_err(TranscribeError::InvalidInput)?);
    let vads = make_vads(&sources);

    let req = TranscribeRequest {
        input_path: args.input,
        title: args.title,
        tags: args.tags,
        language: args.lang,
        mono_channel: args.channel,
        started_at: Utc::now(),
    };
    let win = transcription::transcribe(store, engine, req, vads).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session_id": win.session_id,
                "session_dir": win.session_dir,
                "segment_count": win.segment_count,
                "audio_path": win.audio_path,
                "transcript_txt": win.transcript_txt_path,
            }))
            .unwrap_or_default()
        );
    } else {
        println!("✓ Sessão salva em {}", win.session_dir.display());
        println!(
            "  {} segmentos | áudio: {} | transcrição: {}",
            win.segment_count,
            win.audio_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "sem áudio".into()),
            win.transcript_txt_path.display()
        );
    }
    Ok(win)
}

// Alias público usado pelo exemplo `batch_transcribe` (mesma construção do comando).
pub type AppleBatchSttEngine = AppleBatchStt;
