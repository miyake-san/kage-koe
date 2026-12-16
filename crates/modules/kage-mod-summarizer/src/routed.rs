//! Adaptador `LlmClient` → `ResilientRouter` (RFC 04 §3.2.3): cada chamada do summarizer
//! (inclusive cada etapa do map-reduce) vira um `ChatRequest` roteado pela cadeia de clientes
//! BYOK do `kage-mod-llm`, com o mesmo `PrivacyProfile`, circuit breaker e failover do router.
//!
//! **Sem fila durável aqui:** o adaptador força `durable = false`. Uma chamada isolada do
//! map-reduce não é um job reprocessável (o payload seria só `{"queued":true}`); quem quiser
//! reprocessar um resumo inteiro enfileira o job `summarize_session` da outbox.

use std::sync::Arc;

use async_trait::async_trait;
use kage_core_router::{ProviderFailure, ResilientRouter, RoutePolicy, RouterExecutionError};
use kage_mod_llm::{ChatRequest, ChatResponse};

use crate::llm::{LlmClient, LlmError, LlmReply};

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
    /// `policy.durable` é ignorado (sempre `false`; ver o doc do módulo).
    pub fn new(router: Arc<ChatRouter>, mut policy: RoutePolicy) -> Self {
        policy.durable = false;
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
        Ok(self
            .complete_with_provenance(system_prompt, user_prompt)
            .await?
            .text)
    }

    async fn complete_with_provenance(
        &self,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<LlmReply, LlmError> {
        let request = ChatRequest::new(system_prompt, user_prompt)
            .with_temperature(self.temperature)
            .with_max_tokens(self.max_tokens);
        match self.router.execute(&request, &self.policy).await {
            Ok(response) => Ok(LlmReply {
                text: response.text,
                provider: Some(response.provider_id),
            }),
            Err(RouterExecutionError::NonRetryable(failure)) => Err(LlmError::Failure(failure)),
            // Esgotado: transitório, o resumo inteiro pode ser reprocessado depois.
            Err(other) => Err(LlmError::Failure(ProviderFailure::Transient(
                other.to_string(),
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kage_core_router::{PrivacyProfile, RetryPolicy, RouteDomain};

    #[test]
    fn durable_policy_is_forced_off() {
        let router: Arc<ChatRouter> =
            Arc::new(ResilientRouter::new(vec![], None, RouteDomain::Llm));
        let client = RoutedLlmClient::new(
            router,
            RoutePolicy {
                privacy_profile: PrivacyProfile::HybridWithLocalFallback,
                candidates: vec![],
                retry: RetryPolicy::default(),
                durable: true,
                domain: RouteDomain::Llm,
            },
        );
        assert!(!client.policy().durable);
    }
}
