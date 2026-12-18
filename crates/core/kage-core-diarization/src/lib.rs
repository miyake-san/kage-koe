//! Diarização híbrida (separação física de canal + embeddings) e memória de voiceprints.
//!
//! Inspirado na memória persistente de palestrantes do Biscotti (design clean-room).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum DiarizationError {
    #[error("modelo de diarização indisponível: {0}")]
    ModelUnavailable(String),
    #[error("erro ao consultar voiceprints locais: {0}")]
    Store(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceprintProfile {
    pub id: Uuid,
    pub display_name: String,
    pub embedding: Vec<f32>,
}

#[async_trait]
pub trait VoiceprintStore: Send + Sync {
    async fn match_speaker(
        &self,
        embedding: &[f32],
        threshold: f32,
    ) -> Result<Option<VoiceprintProfile>, DiarizationError>;
    async fn upsert_profile(&self, profile: VoiceprintProfile) -> Result<(), DiarizationError>;
}
