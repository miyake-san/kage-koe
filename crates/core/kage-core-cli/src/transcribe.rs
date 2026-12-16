//! Interface de terminal do `kage-core transcribe` (só `macos-live`).
//!
//! Monta o motor real de Apple Speech (`SequentialRecognizer`, `partials = false`) e um detector
//! de VAD por canal (`live::make_vad`: Silero se configurado, senão energia), e delega a lógica
//! independente de SO para [`super::transcription::transcribe`] (arquivo → sessão nova) e
//! [`super::transcription::retranscribe_session`] (`--session <id>` → troca o transcript).

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use crate::bleed::BleedGateConfig;
use crate::live;
use crate::recording::ChannelLanguages;
use crate::transcription::{
    self, RetranscribeOutcome, RetranscribeRequest, SttEngine, SttEvent, TranscribeError,
    TranscribeOptions, TranscribeOutcome, TranscribeRequest,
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
    /// Idioma do mic ("Você") e do sistema ("Remoto").
    pub languages: ChannelLanguages,
    pub channel: AudioChannelSource,
    /// Bleed gate das falas do mic (`None` = desligado; só roda em arquivo estéreo).
    pub bleed_gate: Option<BleedGateConfig>,
}

/// Estimativa barata dos canais do arquivo, para montar o motor e os VADs antes de transcrever.
/// O canal do mono é o pedido em `--channel` (e com ele o idioma certo).
fn channels_of(
    input: &std::path::Path,
    mono: AudioChannelSource,
) -> Result<Vec<AudioChannelSource>, TranscribeError> {
    let decoded = transcription::decode_audio(input)?;
    let (_mode, tracks) = transcription::split_channels(&decoded, mono);
    Ok(tracks.into_iter().map(|t| t.source).collect())
}

pub async fn run(
    store: Arc<dyn SessionStore>,
    args: TranscribeArgs,
    json: bool,
) -> Result<TranscribeOutcome, TranscribeError> {
    let sources = channels_of(&args.input, args.channel)?;
    if sources.is_empty() {
        return Err(TranscribeError::Empty(format!("{}", args.input.display())));
    }
    // Só os idiomas dos canais que o arquivo tem.
    live::ensure_speech_ready_for(&args.languages, &sources)
        .map_err(TranscribeError::InvalidInput)?;
    let engine: Arc<dyn SttEngine> = Arc::new(
        AppleBatchStt::with_languages(&args.languages, &sources)
            .map_err(TranscribeError::InvalidInput)?,
    );
    let vads = make_vads(&sources);

    let languages = args.languages;
    let req = TranscribeRequest {
        input_path: args.input,
        title: args.title,
        tags: args.tags,
        language: languages.mic.clone(),
        mono_channel: args.channel,
        started_at: Utc::now(),
    };
    let options = TranscribeOptions {
        language_remote: Some(languages.remote.clone()),
        bleed_gate: args.bleed_gate,
    };
    let win = transcription::transcribe_with(store, engine, req, options, vads).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session_id": win.session_id,
                "session_dir": win.session_dir,
                "segment_count": win.segment_count,
                "audio_path": win.audio_path,
                "transcript_txt": win.transcript_txt_path,
                "languages": { "mic": languages.mic, "remote": languages.remote },
                "bleed_gate": win.bleed_discarded.map(|n| serde_json::json!({ "discarded": n })),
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
        if let Some(n) = win.bleed_discarded {
            println!("  bleed gate: {n} falas do mic descartadas (eco do alto-falante)");
        }
    }
    Ok(win)
}

/// Argumentos de `kage-core transcribe --session <id>`.
pub struct RetranscribeArgs {
    /// Id da sessão ou um prefixo único dele.
    pub session: String,
    /// Idioma do mic ("Você") e do sistema ("Remoto").
    pub languages: ChannelLanguages,
    /// Canal do áudio mono; `None` = o canal do transcript atual (se for um só), senão `system`.
    pub channel: Option<AudioChannelSource>,
    /// Bleed gate das falas do mic (`None` = desligado; só roda em áudio estéreo).
    pub bleed_gate: Option<BleedGateConfig>,
}

/// Retranscreve o áudio final de uma sessão encerrada com o Apple Speech e troca o transcript
/// dela (o anterior fica em `transcript.prev.json`).
pub async fn run_session(
    store: Arc<dyn SessionStore>,
    args: RetranscribeArgs,
    json: bool,
) -> Result<RetranscribeOutcome, TranscribeError> {
    // Valida a sessão antes de montar o reconhecedor: erro claro e rápido, sem STT.
    let target = transcription::find_session_audio(store.as_ref(), &args.session).await?;
    let mono = args
        .channel
        .or(target.previous_channel)
        .unwrap_or(AudioChannelSource::SystemAudio);
    let sources = channels_of(&target.audio_path, mono)?;
    if sources.is_empty() {
        return Err(TranscribeError::Empty(format!(
            "{}",
            target.audio_path.display()
        )));
    }
    live::ensure_speech_ready_for(&args.languages, &sources)
        .map_err(TranscribeError::InvalidInput)?;
    let engine: Arc<dyn SttEngine> = Arc::new(
        AppleBatchStt::with_languages(&args.languages, &sources)
            .map_err(TranscribeError::InvalidInput)?,
    );
    let vads = make_vads(&sources);

    let languages = args.languages;
    let req = RetranscribeRequest {
        language: languages.mic.clone(),
        mono_channel: mono,
    };
    let options = TranscribeOptions {
        language_remote: Some(languages.remote.clone()),
        bleed_gate: args.bleed_gate,
    };
    let out =
        transcription::retranscribe_session(store, engine, &target, req, options, vads).await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "session_id": out.session_id,
                "session_dir": out.session_dir,
                "segment_count": out.segment_count,
                "audio_path": out.audio_path,
                "transcript_txt": out.transcript_txt_path,
                "previous_transcript": out.previous_transcript_path,
                "languages": { "mic": languages.mic, "remote": languages.remote },
                "bleed_gate": out.bleed_discarded.map(|n| serde_json::json!({ "discarded": n })),
            }))
            .unwrap_or_default()
        );
    } else {
        println!("✓ Sessão retranscrita: {}", out.session_dir.display());
        println!(
            "  {} segmentos | áudio: {} | transcrição: {}",
            out.segment_count,
            out.audio_path.display(),
            out.transcript_txt_path.display()
        );
        if let Some(prev) = &out.previous_transcript_path {
            println!("  transcrição anterior: {}", prev.display());
        }
        if let Some(n) = out.bleed_discarded {
            println!("  bleed gate: {n} falas do mic descartadas (eco do alto-falante)");
        }
    }
    Ok(out)
}

// Alias público usado pelo exemplo `batch_transcribe` (mesma construção do comando).
pub type AppleBatchSttEngine = AppleBatchStt;
