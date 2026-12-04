//! Estúdio de Voz desacoplado (inspirado em `jamiepine/voicebox`).
//!
//! Arquitetura em 3 camadas plugáveis:
//! 1. TTS leve embutido em Rust + ONNX (`kokoro-onnx` / `sherpa-onnx`, zero Python)
//! 2. Sidecar local sob demanda (FastAPI + MLX/PyTorch/CUDA via `uv`, auto-shutdown por ociosidade)
//! 3. Bridge remoto para instância Voicebox ou APIs cloud via Router

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum VoiceStudioError {
    #[error("runtime do Voice Studio não instalado ou offline: {0}")]
    RuntimeUnavailable(String),
    #[error("erro na síntese/clonagem de voz: {0}")]
    Synthesis(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VoiceEngineTier {
    EmbeddedOnnx,
    LocalVoiceboxSidecar,
    RemoteOrCloudApi,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceProfile {
    pub id: Uuid,
    pub name: String,
    pub engine_tier: VoiceEngineTier,
    pub reference_audio: Option<PathBuf>,
    pub voice_design_prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryTrackSegment {
    pub track_index: u32,
    pub start_ms: u64,
    pub voice_profile_id: Uuid,
    pub text: String,
}

#[async_trait]
pub trait VoiceSynthesisClient: Send + Sync {
    async fn synthesize_to_file(
        &self,
        profile: &VoiceProfile,
        text: &str,
        output_path: PathBuf,
    ) -> Result<PathBuf, VoiceStudioError>;
}
