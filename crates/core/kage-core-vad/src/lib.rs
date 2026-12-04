//! Voice Activity Detection (VAD) — porta para Silero ONNX.
//!
//! Filtra silêncio e ruído antes do STT para eliminar alucinações do Whisper
//! e economizar chamadas em provedores pagos via API.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum VadError {
    #[error("modelo VAD não carregado: {0}")]
    ModelNotLoaded(String),
    #[error("taxa de amostragem não suportada: {0} Hz")]
    UnsupportedSampleRate(u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadDecision {
    pub is_speech: bool,
    pub probability: f32,
}

/// Porta abstrata para motores de VAD (ex.: Silero ONNX via `ort`).
pub trait VoiceActivityDetector: Send {
    fn process_frame(&mut self, pcm_16khz_mono: &[f32]) -> Result<VadDecision, VadError>;
    fn reset(&mut self);
}
