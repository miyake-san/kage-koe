//! Adaptador `LlmClient` → `ResilientRouter` (RFC 04 §3.2.3): cada chamada do summarizer
//! (inclusive cada etapa do map-reduce) vira um `ChatRequest` roteado pela cadeia de clientes
//! BYOK do `kage-mod-llm`, com o mesmo `PrivacyProfile`, circuit breaker e failover do router.

use std::sync::Arc;

use async_trait::async_trait;
use kage_core_router::{ProviderFailure, ResilientRouter, RoutePolicy, RouterExecutionError};
use kage_mod_llm::{ChatRequest, ChatResponse};

use crate::llm::{LlmClient, LlmError};

/// Router de chat compartilhado (um por processo, para os circuitos valerem entre chamadas).
pub type ChatRouter = ResilientRouter<ChatRequest, ChatResponse>;

/// `LlmClient` de produção: roteia cada pedido pela política `policy`.
pub struct RoutedLlmClient {
    router: Arc<ChatRouter>,
    policy: RoutePolicy,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
}

impl RoutedLlmClient {
    pub fn new(router: Arc<ChatRouter>, policy: RoutePolicy) -> Self {
        Self {
            router,
            policy,
            temperature: None,
            max_tokens: None,
        }
    }

    /// Temperatura e teto de tokens enviados em todo pedido (`None` = padrão do provedor).
    pub fn with_generation(mut self, temperature: Option<f32>, max_tokens: Option<u32>) -> Self {
        self.temperature = temperature;
        self.max_tokens = max_tokens;
        self
    }

    pub fn policy(&self) -> &RoutePolicy {
        &self.policy
    }
}

#[async_trait]
impl LlmClient for RoutedLlmClient {
    async fn complete(&self, system_prompt: &str, user_prompt: &str) -> Result<String, LlmError> {
        let request = ChatRequest::new(system_prompt, user_prompt)
            .with_temperature(self.temperature)
            .with_max_tokens(self.max_tokens);
        match self.router.execute(&request, &self.policy).await {
            Ok(response) => Ok(response.text),
            Err(RouterExecutionError::NonRetryable(failure)) => Err(LlmError::Failure(failure)),
            // Esgotado (enfileirado ou não): transitório, pode ser reprocessado depois.
            Err(other) => Err(LlmError::Failure(ProviderFailure::Transient(
                other.to_string(),
            ))),
        }
    }
}
