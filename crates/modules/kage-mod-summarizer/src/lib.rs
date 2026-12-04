//! Módulo desacoplado de resumos com fusão de notas manuais + transcrição + templates MiniJinja.

use async_trait::async_trait;
use kage_core_bus::SessionMetadata;
use kage_core_router::ProviderFailure;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryRequest {
    pub template_id: String,
    pub metadata: SessionMetadata,
    /// Anotações livres digitadas pelo usuário (âncora de prioridade estilo Granola/Humla).
    pub manual_notes_md: Option<String>,
    pub transcript_text: String,
    pub output_language: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryOutput {
    pub markdown: String,
    pub provider_used: String,
}

#[async_trait]
pub trait SummarizerEngine: Send + Sync {
    async fn summarize(&self, request: &SummaryRequest) -> Result<SummaryOutput, ProviderFailure>;
}
