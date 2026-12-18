//! Anthropic Messages API: `POST {base}/v1/messages`, cabeçalhos `x-api-key` e
//! `anthropic-version`.

use std::sync::Arc;

use async_trait::async_trait;
use kage_core_bus::SecretVault;
use kage_core_router::{ProviderFailure, ProviderLocality, RoutedProvider};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::HttpCore;
use crate::{
    ChatRequest, ChatResponse, ChatRole, LlmConfigError, LlmEndpoint, ProviderKind,
    DEFAULT_MAX_TOKENS,
};

/// Versão da API enviada em `anthropic-version`.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Cliente da Messages API (cloud).
pub struct AnthropicClient {
    core: HttpCore,
    vault: Arc<dyn SecretVault>,
}

impl std::fmt::Debug for AnthropicClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnthropicClient")
            .field("core", &self.core)
            .finish_non_exhaustive()
    }
}

impl AnthropicClient {
    pub fn new(endpoint: LlmEndpoint, vault: Arc<dyn SecretVault>) -> Result<Self, LlmConfigError> {
        Ok(Self {
            core: HttpCore::new(endpoint, ProviderKind::Anthropic.default_secret_name())?,
            vault,
        })
    }
}

pub(crate) fn build_body(req: &ChatRequest, model: &str) -> Value {
    let messages: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            json!({
                "role": match m.role { ChatRole::User => "user", ChatRole::Assistant => "assistant" },
                "content": m.content,
            })
        })
        .collect();
    let mut body = json!({
        "model": model,
        "max_tokens": req.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        "messages": messages,
    });
    if let Some(system) = &req.system {
        body["system"] = json!(system);
    }
    if let Some(t) = req.temperature {
        body["temperature"] = json!(t);
    }
    body
}

#[derive(Deserialize)]
struct MessagesResponse {
    content: Vec<ContentBlock>,
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

/// Concatena os blocos `text` da resposta.
pub(crate) fn parse_text(bytes: &[u8]) -> Result<String, String> {
    let parsed: MessagesResponse =
        serde_json::from_slice(bytes).map_err(|e| format!("JSON inesperado: {e}"))?;
    let text: String = parsed
        .content
        .iter()
        .filter(|b| b.kind == "text")
        .filter_map(|b| b.text.as_deref())
        .collect();
    if text.trim().is_empty() {
        return Err("sem bloco de texto em `content`".into());
    }
    Ok(text)
}

#[async_trait]
impl RoutedProvider<ChatRequest, ChatResponse> for AnthropicClient {
    fn provider_id(&self) -> &str {
        self.core.provider_id()
    }

    fn locality(&self) -> ProviderLocality {
        ProviderLocality::CloudApi
    }

    async fn execute(&self, request: &ChatRequest) -> Result<ChatResponse, ProviderFailure> {
        let key = self.core.api_key(self.vault.as_ref()).await?;
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("x-api-key"),
            self.core.secret_header("", &key)?,
        );
        headers.insert(
            HeaderName::from_static("anthropic-version"),
            HeaderValue::from_static(ANTHROPIC_VERSION),
        );
        let body = build_body(request, self.core.model());
        let url = self.core.url(&["v1", "messages"]);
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
    use crate::ChatMessage;

    #[test]
    fn body_has_system_max_tokens_and_messages() {
        let mut req = ChatRequest::new("sistema", "olá").with_temperature(Some(0.2));
        req.messages.push(ChatMessage::assistant("resposta"));
        let body = build_body(&req, "modelo-falso");
        assert_eq!(body["model"], "modelo-falso");
        assert_eq!(body["system"], "sistema");
        assert_eq!(body["max_tokens"], DEFAULT_MAX_TOKENS);
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][1]["role"], "assistant");
        assert!(body.get("temperature").is_some());
    }

    #[test]
    fn parses_text_blocks_and_rejects_malformed() {
        let ok = br#"{"content":[{"type":"text","text":"a"},{"type":"tool_use","id":"x"},{"type":"text","text":"b"}]}"#;
        assert_eq!(parse_text(ok).unwrap(), "ab");
        assert!(parse_text(b"nao e json").is_err());
        assert!(parse_text(br#"{"content":[]}"#).is_err());
        assert!(parse_text(br#"{"outra":1}"#).is_err());
    }
}
