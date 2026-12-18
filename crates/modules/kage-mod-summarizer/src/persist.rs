//! Gera o resumo e o grava pela porta `SessionStore::update_summary` do `kage-core-storage`
//! (`summary.md` atômico + linha em `summaries` + FTS). Falha do LLM não grava nada.

use kage_core_bus::SessionId;
use kage_core_router::ProviderFailure;
use kage_core_storage::{SessionStore, StorageError};
use thiserror::Error;

use crate::{SummarizerEngine, SummaryRequest};

#[derive(Debug, Error)]
pub enum PersistSummaryError {
    /// O LLM (ou o template) falhou; nada foi gravado.
    #[error("falha ao gerar o resumo: {0}")]
    Summarize(ProviderFailure),
    /// O resumo foi gerado, mas não pôde ser gravado.
    #[error("falha ao gravar o resumo: {0}")]
    Storage(#[from] StorageError),
}

/// Resultado de [`summarize_and_persist`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistedSummary {
    pub session_id: SessionId,
    pub template_id: String,
    pub provider_used: String,
    /// SHA-256 do `summary.md` gravado.
    pub sha256: String,
    pub markdown: String,
}

/// Gera o resumo de `request` com `engine` e grava em `session_id` via `update_summary`.
/// A gravação só acontece depois de um resumo completo: erro do LLM não toca o disco nem o índice.
pub async fn summarize_and_persist(
    engine: &dyn SummarizerEngine,
    store: &dyn SessionStore,
    session_id: SessionId,
    request: &SummaryRequest,
) -> Result<PersistedSummary, PersistSummaryError> {
    let output = engine
        .summarize(request)
        .await
        .map_err(PersistSummaryError::Summarize)?;
    let sha256 = store
        .update_summary(session_id, &output.markdown, &request.template_id)
        .await?;
    Ok(PersistedSummary {
        session_id,
        template_id: request.template_id.clone(),
        provider_used: output.provider_used,
        sha256,
        markdown: output.markdown,
    })
}
