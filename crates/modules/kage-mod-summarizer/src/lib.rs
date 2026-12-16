//! Módulo desacoplado de resumos: fusão (notas > transcrição > metadados), templates MiniJinja
//! com frontmatter YAML (modo *strict undefined*) e map-reduce hierárquico (RFC 04 §3.2).
//!
//! A fusão e a renderização são lógica pura, com relógio injetável no `generated_at`. O LLM entra
//! pela porta `LlmClient`: em produção, o [`RoutedLlmClient`] roteia cada chamada pelo
//! `ResilientRouter` com os clientes BYOK do `kage-mod-llm`; nos testes, um mock ou um servidor
//! HTTP local. A gravação usa só a porta `SessionStore` do `kage-core-storage`
//! ([`summarize_and_persist`]).

pub mod generate;
pub mod llm;
pub mod persist;
pub mod routed;
pub mod templates;

use async_trait::async_trait;
use kage_core_bus::SessionMetadata;
use kage_core_router::ProviderFailure;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub use generate::{
    build_prompts, estimate_tokens, extract_json, fuse, generate, generate_with_provenance,
    split_transcript, FurnishedContext, GeneratedSummary, CONTEXT_BUDGET_TOKENS, UNKNOWN_PROVIDER,
};
pub use llm::{LlmClient, LlmError, LlmReply, MockLlm};
pub use persist::{summarize_and_persist, PersistSummaryError, PersistedSummary};
pub use routed::{ChatRouter, RoutedLlmClient};
pub use templates::{builtin, parse_template, render, Template};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryRequest {
    pub template_id: String,
    pub metadata: SessionMetadata,
    /// Data/hora de início da reunião (injetada pelo orquestrador; usada no `meeting.date`).
    #[serde(default)]
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Anotações livres digitadas pelo usuário (âncora de prioridade).
    pub manual_notes_md: Option<String>,
    pub transcript_text: String,
    pub output_language: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryOutput {
    /// Markdown final, com frontmatter de `template_id`/`provider`/`generated_at`.
    pub markdown: String,
    pub provider_used: String,
}

#[async_trait]
pub trait SummarizerEngine: Send + Sync {
    async fn summarize(&self, request: &SummaryRequest) -> Result<SummaryOutput, ProviderFailure>;
}

/// Implementação de referência: carrega o template embutido, funde e gera com um `LlmClient`.
pub struct TemplateSummarizer {
    llm: Arc<dyn LlmClient>,
}

impl TemplateSummarizer {
    pub fn new(llm: Arc<dyn LlmClient>) -> Self {
        Self { llm }
    }
}

#[async_trait]
impl SummarizerEngine for TemplateSummarizer {
    async fn summarize(&self, request: &SummaryRequest) -> Result<SummaryOutput, ProviderFailure> {
        let template = templates::builtin(&request.template_id).ok_or_else(|| {
            ProviderFailure::InvalidRequest(format!(
                "template `{}` não existe",
                request.template_id
            ))
        })?;
        let ctx = fuse(
            &request.metadata.title.clone().unwrap_or_default(),
            request.started_at,
            &request.metadata.attendees,
            &request.metadata.tags,
            request.manual_notes_md.clone(),
            &request.transcript_text,
        );
        let now = || chrono::Utc::now();
        // Preserva a classificação do router (`Auth`, `InvalidRequest`…) quando houver.
        let generated = generate_with_provenance(&self.llm, &template, &ctx, &now)
            .await
            .map_err(LlmError::into_provider_failure)?;
        Ok(SummaryOutput {
            markdown: generated.markdown,
            provider_used: generated.provider_used,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn summarize_via_engine_returns_output() {
        let llm: Arc<dyn LlmClient> = Arc::new(MockLlm::default());
        let engine = TemplateSummarizer::new(llm);
        let req = SummaryRequest {
            template_id: "executive-minutes".into(),
            metadata: SessionMetadata {
                title: Some("Reunião Q3".into()),
                attendees: vec!["Ana".into()],
                tags: vec!["planejamento".into()],
                ..SessionMetadata::default()
            },
            started_at: Some(chrono::Utc::now()),
            manual_notes_md: Some("Decidido: auditoria".into()),
            transcript_text: "Precisamos revisar o plano de contingência".into(),
            output_language: "pt-BR".into(),
        };
        let out = engine.summarize(&req).await.unwrap();
        let low = out.markdown.to_lowercase();
        assert!(out.markdown.contains("Reunião Q3"));
        assert!(low.contains("auditoria fiscal"));
        assert!(out.markdown.contains("Ana"));
        assert_eq!(out.provider_used, "llm");
    }
}
