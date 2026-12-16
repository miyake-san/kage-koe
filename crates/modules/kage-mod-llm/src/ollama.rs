//! Ollama `/api/chat` (local, sem chave): `POST {base}/api/chat` com `stream: false`.
//!
//! **Localidade:** o cliente só se declara local (`OnDeviceLocalModel`) quando as duas condições
//! valem:
//! - a URL base é de loopback (`localhost`, `127.0.0.0/8`, `::1`). Um Ollama em outro host da
//!   rede vira `CloudApi`;
//! - o modelo não é um modelo "cloud" do Ollama (>= 0.12): tag terminada em `-cloud` ou `:cloud`
//!   (por exemplo `gpt-oss:120b-cloud`). O daemon local repassa esses modelos para fora, então
//!   eles viram `CloudApi` mesmo com a base no loopback.
//!
//! Assim `AirGappedLocalOnly` continua garantindo que nada sai da máquina.

use async_trait::async_trait;
use kage_core_router::{ProviderFailure, ProviderLocality, RoutedProvider};
use reqwest::header::HeaderMap;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::http::HttpCore;
use crate::{ChatRequest, ChatResponse, ChatRole, LlmConfigError, LlmEndpoint, ProviderKind};

/// Cliente do Ollama (local).
#[derive(Debug)]
pub struct OllamaClient {
    core: HttpCore,
}

impl OllamaClient {
    pub fn new(endpoint: LlmEndpoint) -> Result<Self, LlmConfigError> {
        Ok(Self {
            core: HttpCore::new(endpoint, ProviderKind::Ollama.default_secret_name())?,
        })
    }

    /// `true` quando o modelo é executado fora da máquina pelo daemon (tag `-cloud`/`:cloud`).
    pub fn is_cloud_model(&self) -> bool {
        is_cloud_model(self.core.model())
    }
}

/// Modelo "cloud" do Ollama: a tag termina em `-cloud` ou `:cloud` (sem diferenciar caixa).
pub(crate) fn is_cloud_model(model: &str) -> bool {
    let model = model.trim().to_ascii_lowercase();
    model.ends_with("-cloud") || model.ends_with(":cloud")
}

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
    let mut body = json!({"model": model, "messages": messages, "stream": false});
    let mut options = serde_json::Map::new();
    if let Some(t) = req.temperature {
        options.insert("temperature".into(), json!(t));
    }
    if let Some(max) = req.max_tokens {
        options.insert("num_predict".into(), json!(max));
    }
    if !options.is_empty() {
        body["options"] = Value::Object(options);
    }
    body
}

#[derive(Deserialize)]
struct ChatReply {
    message: ReplyMessage,
}

#[derive(Deserialize)]
struct ReplyMessage {
    #[serde(default)]
    content: String,
}

pub(crate) fn parse_text(bytes: &[u8]) -> Result<String, String> {
    let parsed: ChatReply =
        serde_json::from_slice(bytes).map_err(|e| format!("JSON inesperado: {e}"))?;
    if parsed.message.content.trim().is_empty() {
        return Err("sem `message.content`".into());
    }
    Ok(parsed.message.content)
}

#[async_trait]
impl RoutedProvider<ChatRequest, ChatResponse> for OllamaClient {
    fn provider_id(&self) -> &str {
        self.core.provider_id()
    }

    fn locality(&self) -> ProviderLocality {
        if self.core.is_loopback() && !self.is_cloud_model() {
            ProviderLocality::OnDeviceLocalModel
        } else {
            ProviderLocality::CloudApi
        }
    }

    async fn execute(&self, request: &ChatRequest) -> Result<ChatResponse, ProviderFailure> {
        let body = build_body(request, self.core.model());
        let url = self.core.url(&["api", "chat"]);
        let bytes = self
            .core
            .post_json(url, HeaderMap::new(), &body, None)
            .await?;
        let text = parse_text(&bytes).map_err(|e| self.core.malformed(&e, None))?;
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
    fn body_disables_streaming_and_maps_options() {
        let req = ChatRequest::new("sistema", "olá")
            .with_temperature(Some(0.2))
            .with_max_tokens(Some(32));
        let body = build_body(&req, "modelo-falso:7b");
        assert_eq!(body["model"], "modelo-falso:7b");
        assert_eq!(body["stream"], false);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["options"]["num_predict"], 32);
    }

    #[test]
    fn remote_ollama_is_not_local() {
        let local =
            OllamaClient::new(LlmEndpoint::new("o", "http://127.0.0.1:11434", "m")).unwrap();
        assert_eq!(local.locality(), ProviderLocality::OnDeviceLocalModel);
        let remote =
            OllamaClient::new(LlmEndpoint::new("o", "http://10.0.0.5:11434", "m")).unwrap();
        assert_eq!(remote.locality(), ProviderLocality::CloudApi);
        assert!(remote.is_remote());
    }

    #[test]
    fn cloud_models_are_not_local_even_on_loopback() {
        for model in [
            "gpt-oss:120b-cloud",
            "qwen3-coder:480b-CLOUD",
            "deepseek-v3.1:cloud",
            "modelo-falso-cloud",
        ] {
            let c =
                OllamaClient::new(LlmEndpoint::new("o", "http://127.0.0.1:11434", model)).unwrap();
            assert!(c.is_cloud_model(), "{model}");
            assert_eq!(c.locality(), ProviderLocality::CloudApi, "{model}");
        }
        for model in ["qwen2.5:14b-instruct", "cloudy:7b", "modelo-cloud-falso:1b"] {
            let c =
                OllamaClient::new(LlmEndpoint::new("o", "http://127.0.0.1:11434", model)).unwrap();
            assert_eq!(
                c.locality(),
                ProviderLocality::OnDeviceLocalModel,
                "{model}"
            );
        }
    }

    #[test]
    fn parses_message_and_rejects_malformed() {
        assert_eq!(
            parse_text(br#"{"message":{"role":"assistant","content":"oi"},"done":true}"#).unwrap(),
            "oi"
        );
        assert!(parse_text(br#"{"error":"model not found"}"#).is_err());
        assert!(parse_text(br#"{"message":{"content":""}}"#).is_err());
    }
}
