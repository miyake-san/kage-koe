//! Porta do motor de STT dentro do worker.
//!
//! O laço do worker (`server`) só conhece esta trait. Implementações: [`crate::fake::FakeEngine`]
//! (determinístico, sempre disponível) e `WhisperEngine` (feature `whisper`).

use thiserror::Error;

use kage_worker_protocol::{ErrorKind, InitParams, WorkerSegment};

/// Áudio de um pedido.
#[derive(Debug, Clone, Copy)]
pub struct AudioChunk<'a> {
    pub sample_rate_hz: u32,
    pub pcm: &'a [f32],
    /// Idioma deste pedido (sobrepõe o do `Init`).
    pub language: Option<&'a str>,
}

impl AudioChunk<'_> {
    /// Duração do áudio em milissegundos.
    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate_hz == 0 {
            return 0;
        }
        (self.pcm.len() as u64).saturating_mul(1_000) / u64::from(self.sample_rate_hz)
    }
}

/// Falha de um motor, já classificada para o cliente.
#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct EngineError {
    pub kind: ErrorKind,
    pub message: String,
}

impl EngineError {
    pub fn retryable(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Retryable,
            message: message.into(),
        }
    }

    pub fn fatal(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Fatal,
            message: message.into(),
        }
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::InvalidRequest,
            message: message.into(),
        }
    }
}

/// Motor de transcrição carregado em memória. Vive só dentro do processo do worker.
pub trait SttEngine: Send {
    /// Nome curto devolvido em `Ready` (`"fake"`, `"whisper"`).
    fn name(&self) -> &str;

    /// Transcreve um trecho. Os tempos devolvidos são relativos ao início do trecho.
    fn transcribe(&mut self, audio: AudioChunk<'_>) -> Result<Vec<WorkerSegment>, EngineError>;
}

/// Cria o motor a partir do `Init` (carrega o modelo).
pub type EngineFactory =
    Box<dyn FnMut(&InitParams) -> Result<Box<dyn SttEngine>, EngineError> + Send>;
