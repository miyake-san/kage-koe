//! Porta `LlmClient` (async) + mock para testes. A implementação de produção é o
//! [`RoutedLlmClient`](crate::routed::RoutedLlmClient), que chama o `ResilientRouter` com a cadeia
//! de clientes BYOK do `kage-mod-llm`.

use async_trait::async_trait;
use kage_core_router::ProviderFailure;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("erro do provedor LLM: {0}")]
    Provider(String),
    /// Falha classificada pelo router (preserva `Auth`, `InvalidRequest`, `RateLimited`…).
    #[error("falha do provedor LLM: {0}")]
    Failure(ProviderFailure),
}

impl LlmError {
    /// Converte para a taxonomia do router; erros sem classificação viram `Transient`.
    pub fn into_provider_failure(self) -> ProviderFailure {
        match self {
            Self::Failure(failure) => failure,
            Self::Provider(message) => ProviderFailure::Transient(message),
        }
    }
}

/// Resposta com a proveniência: `provider` é o `provider_id` que respondeu, quando o cliente
/// sabe (por exemplo, depois de um failover no router).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmReply {
    pub text: String,
    pub provider: Option<String>,
}

/// Cliente LLM genérico (injetado, mock nos testes).
#[async_trait]
pub trait LlmClient: Send + Sync {
    /// Devolve o texto de resposta para `system_prompt` + `user_prompt`.
    async fn complete(&self, system_prompt: &str, user_prompt: &str) -> Result<String, LlmError>;

    /// Como [`LlmClient::complete`], com o provedor que respondeu. O padrão não sabe o provedor.
    async fn complete_with_provenance(
        &self,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<LlmReply, LlmError> {
        Ok(LlmReply {
            text: self.complete(system_prompt, user_prompt).await?,
            provider: None,
        })
    }
}

/// Mock determinístico que devolve um JSON pré-definido.
pub struct MockLlm {
    pub reply: String,
}

impl Default for MockLlm {
    fn default() -> Self {
        Self {
            reply: SAMPLE_JSON.to_string(),
        }
    }
}

pub const SAMPLE_JSON: &str = r#"{
  "overview": "Reunião para alinhar o plano de contingência e o orçamento trimestral.",
  "decisions": ["Adotar auditoria fiscal", "Revisar ação corretiva"],
  "action_items": [
    {"owner": "Ana", "task": "Contratar auditoria", "due": "A definir"},
    {"owner": "Maria", "task": "Enviar plano", "due": "Sexta-feira"}
  ],
  "topics": "Orçamento, contingência",
  "blockers": "Nenhum em aberto"
}"#;

#[async_trait]
impl LlmClient for MockLlm {
    async fn complete(&self, _system_prompt: &str, _user_prompt: &str) -> Result<String, LlmError> {
        Ok(self.reply.clone())
    }
}
