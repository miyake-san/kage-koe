//! Contratos do motor híbrido de transcrição (STT).
//!
//! Suporta roteamento por idioma e privacidade entre:
//! - Apple Speech nativo (`SpeechAnalyzer` macOS 26+ / `SFSpeechRecognizer` macOS 14-15)
//! - Modelos locais open-source em workers isolados (`whisper.cpp`, NVIDIA Parakeet ONNX)
//! - Provedores cloud BYOK (Deepgram, Soniox, Groq, OpenAI, Gemini, ElevenLabs)

#[cfg(all(target_os = "macos", feature = "macos-apple-speech"))]
pub mod apple;
pub mod models;
pub mod sequential;
pub mod speech_text;
pub mod streaming;
pub mod whisper_worker;

pub use whisper_worker::{
    WhisperConfigError, WhisperWorkerConfig, WhisperWorkerProvider, WorkerError,
};

#[cfg(feature = "model-download")]
pub use models::HttpModelManager;
pub use models::{ModelCatalogEntry, ModelManager, ModelManagerError};

pub use sequential::{RecognizerMonitor, SequentialRecognizer, SequentialStats};

pub use streaming::{LiveStats, LiveTranscriber, StreamingSttSession, SttStreamEvent};

use async_trait::async_trait;
use kage_core_bus::{AudioChannelSource, SessionId, TranscriptSegment};
use kage_core_router::ProviderFailure;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SttRequest {
    pub session_id: SessionId,
    pub channel: AudioChannelSource,
    pub sample_rate_hz: u32,
    pub pcm_samples: Vec<f32>,
    pub language_hint: Option<String>,
    /// Vocabulário customizado / nomes de participantes do calendário.
    pub hotwords: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SttLocality {
    OnDeviceNative,
    OnDeviceLocalModel,
    CloudApi,
}

#[async_trait]
pub trait SttProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn locality(&self) -> SttLocality;
    fn supports_language(&self, locale: &str) -> bool;
    async fn transcribe(
        &self,
        request: &SttRequest,
    ) -> Result<Vec<TranscriptSegment>, ProviderFailure>;
}
