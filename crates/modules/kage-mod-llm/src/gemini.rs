//! Gemini `generateContent`: `POST {base}/v1beta/models/{modelo}:generateContent`, cabeçalho
//! `x-goog-api-key`. A chave nunca vai na consulta da URL (`?key=`), para não aparecer em logs de
//! proxy nem em mensagens de erro.

use std::sync::Arc;

use async_trait::async_trait;
use kage_core_bus::SecretVault;
use kage_core_router::{ProviderFailure, ProviderLocality, RoutedProvider};
use reqwest::header::{HeaderMap, HeaderName};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::HttpCore;
use crate::{ChatRequest, ChatResponse, ChatRole, LlmConfigError, LlmEndpoint, ProviderKind};

/// Cliente do `generateContent` (cloud).
pub struct GeminiClient {
    core: HttpCore,
    vault: Arc<dyn SecretVault>,
}

impl std::fmt::Debug for GeminiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeminiClient")
            .field("core", &self.core)
            .finish_non_exhaustive()
    }
}

impl GeminiClient {
    pub fn new(endpoint: LlmEndpoint, vault: Arc<dyn SecretVault>) -> Result<Self, LlmConfigError> {
        Ok(Self {
            core: HttpCore::new(endpoint, ProviderKind::Gemini.default_secret_name())?,
            vault,
        })
    }
}

pub(crate) fn build_body(req: &ChatRequest) -> Value {
    let contents: Vec<Value> = req
        .messages
        .iter()
        .map(|m| {
            json!({
                "role": match m.role { ChatRole::User => "user", ChatRole::Assistant => "model" },
                "parts": [{"text": m.content}],
            })
        })
        .collect();
    let mut body = json!({"contents": contents});
    if let Some(system) = &req.system {
        body["systemInstruction"] = json!({"parts": [{"text": system}]});
    }
    let mut config = serde_json::Map::new();
    if let Some(t) = req.temperature {
        config.insert("temperature".into(), json!(t));
    }
    if let Some(max) = req.max_tokens {
        config.insert("maxOutputTokens".into(), json!(max));
    }
    if !config.is_empty() {
        body["generationConfig"] = Value::Object(config);
    }
    body
}

#[derive(Deserialize)]
struct GenerateResponse {
    #[serde(default)]
    candidates: Vec<Candidate>,
}

#[derive(Deserialize)]
struct Candidate {
    #[serde(default)]
    content: Option<Content>,
}

#[derive(Deserialize)]
struct Content {
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Deserialize)]
struct Part {
    #[serde(default)]
    text: Option<String>,
}

pub(crate) fn parse_text(bytes: &[u8]) -> Result<String, String> {
    let parsed: GenerateResponse =
        serde_json::from_slice(bytes).map_err(|e| format!("JSON inesperado: {e}"))?;
    let text: String = parsed
        .candidates
        .into_iter()
        .next()
        .and_then(|c| c.content)
        .map(|c| c.parts.into_iter().filter_map(|p| p.text).collect())
        .unwrap_or_default();
    if text.trim().is_empty() {
        return Err("sem texto em `candidates[0].content.parts`".into());
    }
    Ok(text)
}

#[async_trait]
impl RoutedProvider<ChatRequest, ChatResponse> for GeminiClient {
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
            HeaderName::from_static("x-goog-api-key"),
            self.core.secret_header("", &key)?,
        );
        let body = build_body(request);
        let method = format!("{}:generateContent", self.core.model());
        let url = self.core.url(&["v1beta", "models", &method]);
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
    fn body_maps_roles_and_system_instruction() {
        let mut req = ChatRequest::new("sistema", "olá")
            .with_temperature(Some(0.1))
            .with_max_tokens(Some(64));
        req.messages.push(ChatMessage::assistant("ok"));
        let body = build_body(&req);
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "sistema");
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["contents"][1]["role"], "model");
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 64);
        let plain = build_body(&ChatRequest::new("", "olá"));
        assert!(plain.get("generationConfig").is_none());
        assert!(plain.get("systemInstruction").is_none());
    }

    #[test]
    fn parses_parts_and_rejects_malformed() {
        let ok =
            br#"{"candidates":[{"content":{"role":"model","parts":[{"text":"a"},{"text":"b"}]}}]}"#;
        assert_eq!(parse_text(ok).unwrap(), "ab");
        assert!(parse_text(br#"{"promptFeedback":{"blockReason":"SAFETY"}}"#).is_err());
        assert!(parse_text(br#"{"candidates":[{}]}"#).is_err());
        assert!(parse_text(b"[1,2").is_err());
    }
}
