//! OpenAI Chat Completions: `POST {base}/v1/chat/completions`, cabeçalho
//! `Authorization: Bearer <chave>`. Também serve a APIs compatíveis (por exemplo, OpenRouter com
//! a base `https://openrouter.ai/api`), com `secret_name` próprio.

use std::sync::Arc;

use async_trait::async_trait;
use kage_core_bus::SecretVault;
use kage_core_router::{ProviderFailure, ProviderLocality, RoutedProvider};
use reqwest::header::{HeaderMap, AUTHORIZATION};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::HttpCore;
use crate::{ChatRequest, ChatResponse, ChatRole, LlmConfigError, LlmEndpoint, ProviderKind};

/// Cliente de Chat Completions (cloud).
pub struct OpenAiClient {
    core: HttpCore,
    vault: Arc<dyn SecretVault>,
}

impl std::fmt::Debug for OpenAiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiClient")
            .field("core", &self.core)
            .finish_non_exhaustive()
    }
}

impl OpenAiClient {
    pub fn new(endpoint: LlmEndpoint, vault: Arc<dyn SecretVault>) -> Result<Self, LlmConfigError> {
        Ok(Self {
            core: HttpCore::new(endpoint, ProviderKind::OpenAi.default_secret_name())?,
            vault,
        })
    }
}

/// O prompt de sistema vai como primeira mensagem `system`. `max_tokens` vira
/// `max_completion_tokens` (o nome atual da API) e só é enviado quando o pedido informa.
pub(crate) fn build_body(req: &ChatRequest, model: &str) -> Value {
    let mut messages = Vec::with_capacity(req.messages.len() + 1);
    if let Some(system) = &req.system {
        messages.push(json!({"role": "system", "content": system}));
    }
    messages.extend(req.messages.iter().map(|m| {
        json!({
            "role": match m.role { ChatRole::User => "user", ChatRole::Assistant => "assistant" },
            "content": m.content,
        })
    }));
    let mut body = json!({"model": model, "messages": messages});
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    if let Some(max) = req.max_tokens {
        body["max_completion_tokens"] = json!(max);
    }
    body
}

#[derive(Deserialize)]
struct CompletionResponse {
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: AssistantMessage,
}

#[derive(Deserialize)]
struct AssistantMessage {
    #[serde(default)]
    content: Option<String>,
}

pub(crate) fn parse_text(bytes: &[u8]) -> Result<String, String> {
    let parsed: CompletionResponse =
        serde_json::from_slice(bytes).map_err(|e| format!("JSON inesperado: {e}"))?;
    let text = parsed
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message.content)
        .unwrap_or_default();
    if text.trim().is_empty() {
        return Err("sem `choices[0].message.content`".into());
    }
    Ok(text)
}

#[async_trait]
impl RoutedProvider<ChatRequest, ChatResponse> for OpenAiClient {
    fn provider_id(&self) -> &str {
        self.core.provider_id()
    }

    fn locality(&self) -> ProviderLocality {
        ProviderLocality::CloudApi
    }

    async fn execute(&self, request: &ChatRequest) -> Result<ChatResponse, ProviderFailure> {
        let key = self.core.api_key(self.vault.as_ref()).await?;
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, self.core.secret_header("Bearer ", &key)?);
        let body = build_body(request, self.core.model());
        let url = self.core.url(&["v1", "chat", "completions"]);
        let bytes = self.core.post_json(url, headers, &body, Some(&key)).await?;
        let text = parse_text(&bytes).map_err(|e| self.core.malformed(&e, Some(&key)))?;
        Ok(ChatResponse {
            text,
            provider_id: self.core.provider_id().to_string(),
            model: self.core.model().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_puts_system_first_and_omits_unset_options() {
        let body = build_body(&ChatRequest::new("sistema", "olá"), "modelo-falso");
        assert_eq!(body["model"], "modelo-falso");
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["role"], "user");
        assert!(body.get("temperature").is_none());
        assert!(body.get("max_completion_tokens").is_none());
        let body = build_body(
            &ChatRequest::new("", "olá").with_max_tokens(Some(10)),
            "modelo-falso",
        );
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["max_completion_tokens"], 10);
    }

    #[test]
    fn parses_first_choice_and_rejects_malformed() {
        let ok = br#"{"choices":[{"message":{"role":"assistant","content":"oi"}}]}"#;
        assert_eq!(parse_text(ok).unwrap(), "oi");
        assert!(parse_text(br#"{"choices":[]}"#).is_err());
        assert!(parse_text(br#"{"choices":[{"message":{"content":null}}]}"#).is_err());
        assert!(parse_text(b"<html>").is_err());
    }
}
