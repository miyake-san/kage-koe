//! Clientes LLM BYOK (Anel Externo): Anthropic (Messages API), OpenAI (Chat Completions),
//! Gemini (`generateContent`) e Ollama (`/api/chat`, local).
//!
//! Cada cliente implementa [`RoutedProvider<ChatRequest, ChatResponse>`](kage_core_router::RoutedProvider)
//! do `kage-core-router`, então o `ResilientRouter` cuida de failover, circuit breaker, retry e
//! do filtro de privacidade: os clientes cloud declaram `ProviderLocality::CloudApi` e o Ollama
//! num endereço de loopback, com modelo que não seja "cloud" (`-cloud`/`:cloud`), declara
//! `OnDeviceLocalModel`, logo `AirGappedLocalOnly` só deixa o Ollama local.
//!
//! # Configuração
//! URL base e modelo são **obrigatórios** ([`LlmEndpoint`]): não há modelo padrão embutido.
//! A URL base é a raiz da API, sem o caminho do endpoint (ex.: `https://api.anthropic.com`,
//! `https://api.openai.com`, `https://generativelanguage.googleapis.com`,
//! `http://127.0.0.1:11434`); cada cliente acrescenta o caminho do seu endpoint. A base não
//! aceita credenciais, consulta (`?…`) nem fragmento, e um cliente com chave fora do loopback
//! exige `https` (a chave nunca trafega em claro).
//!
//! # Segredos
//! A chave é lida do [`SecretVault`](kage_core_bus::SecretVault)
//! (`SecretKey::LlmApiKey("<provedor>")`) **a cada chamada** e nunca é guardada no cliente. Ela
//! vai só num cabeçalho marcado como sensível (nunca na URL), é removida de qualquer mensagem de
//! erro (inclusive do corpo devolvido pelo servidor) e os redirecionamentos HTTP ficam
//! desligados, para que o cabeçalho com a chave nunca siga para outro host. Cofre sem a chave,
//! bloqueado ou com falha no backend vira `ProviderFailure::Auth`.
//!
//! # Erros
//! Status HTTP de erro passam por `ProviderFailure::from_http_status` (com `Retry-After`);
//! falha de rede, tempo esgotado e resposta malformada viram `ProviderFailure::Transient`
//! (failover para o próximo candidato), nunca pânico.

mod anthropic;
mod gemini;
mod http;
mod ollama;
mod openai;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

use std::sync::Arc;
use std::time::Duration;

use kage_core_bus::SecretVault;
use kage_core_router::RoutedProvider;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use anthropic::{AnthropicClient, ANTHROPIC_VERSION};
pub use gemini::GeminiClient;
pub use ollama::OllamaClient;
pub use openai::OpenAiClient;

/// Teto de `max_tokens` usado quando o pedido não informa (a Messages API da Anthropic o exige).
pub const DEFAULT_MAX_TOKENS: u32 = 4_096;

/// Tempo máximo padrão de uma chamada HTTP (conexão + resposta).
pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;

/// Teto do corpo de resposta lido do provedor (defesa contra resposta gigante).
pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Papel de uma mensagem da conversa. O prompt de sistema fica em [`ChatRequest::system`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
}

impl ChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
        }
    }
}

/// Pedido de chat único (sem streaming), comum aos quatro provedores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub system: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub temperature: Option<f32>,
    /// Teto de tokens da resposta; `None` usa [`DEFAULT_MAX_TOKENS`] onde o provedor exige.
    pub max_tokens: Option<u32>,
}

impl ChatRequest {
    /// Pedido com prompt de sistema e uma única mensagem do usuário.
    pub fn new(system: impl Into<String>, user: impl Into<String>) -> Self {
        let system = system.into();
        Self {
            system: (!system.trim().is_empty()).then_some(system),
            messages: vec![ChatMessage::user(user)],
            temperature: None,
            max_tokens: None,
        }
    }

    pub fn with_temperature(mut self, temperature: Option<f32>) -> Self {
        self.temperature = temperature;
        self
    }

    pub fn with_max_tokens(mut self, max_tokens: Option<u32>) -> Self {
        self.max_tokens = max_tokens;
        self
    }
}

/// Resposta de texto de um provedor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatResponse {
    pub text: String,
    /// `provider_id` do cliente que respondeu (útil depois de um failover).
    pub provider_id: String,
    /// Modelo configurado no cliente que respondeu.
    pub model: String,
}

/// Configuração de um endpoint LLM. URL base e modelo são obrigatórios.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmEndpoint {
    /// Id do provedor na cadeia do router (ex.: `anthropic`, `openai`, `ollama_local`).
    pub provider_id: String,
    /// Raiz da API, sem o caminho do endpoint e sem credenciais.
    pub base_url: String,
    /// Id do modelo, obrigatório (não há modelo padrão).
    pub model: String,
    /// Nome da chave no cofre (`SecretKey::LlmApiKey(secret_name)`). `None` usa o nome do
    /// provedor (`anthropic`, `openai`, `gemini`). O Ollama ignora este campo.
    #[serde(default)]
    pub secret_name: Option<String>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

impl LlmEndpoint {
    pub fn new(
        provider_id: impl Into<String>,
        base_url: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            base_url: base_url.into(),
            model: model.into(),
            secret_name: None,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }

    pub fn with_secret_name(mut self, secret_name: impl Into<String>) -> Self {
        self.secret_name = Some(secret_name.into());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        self
    }
}

/// Configuração inválida de um cliente (detectada na construção, antes de qualquer chamada).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum LlmConfigError {
    #[error("campo obrigatório vazio: {0}")]
    MissingField(&'static str),
    #[error("URL base inválida: {0}")]
    InvalidBaseUrl(String),
    #[error("falha ao criar o cliente HTTP: {0}")]
    Http(String),
}

/// Família de API do provedor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    Gemini,
    Ollama,
}

impl ProviderKind {
    /// Nome padrão da chave no cofre (`SecretKey::LlmApiKey(nome)`); o Ollama não usa chave.
    pub fn default_secret_name(self) -> Option<&'static str> {
        match self {
            Self::Anthropic => Some("anthropic"),
            Self::OpenAi => Some("openai"),
            Self::Gemini => Some("gemini"),
            Self::Ollama => None,
        }
    }
}

/// Configuração declarativa de um provedor (por exemplo, lida de `[llm.providers.*]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmProviderConfig {
    pub kind: ProviderKind,
    #[serde(flatten)]
    pub endpoint: LlmEndpoint,
}

/// Provedor roteável de chat, pronto para o `ResilientRouter`.
pub type DynChatProvider = Arc<dyn RoutedProvider<ChatRequest, ChatResponse>>;

/// Constrói o cliente certo para `config`. O cofre é ignorado pelo Ollama.
pub fn build_provider(
    config: &LlmProviderConfig,
    vault: Arc<dyn SecretVault>,
) -> Result<DynChatProvider, LlmConfigError> {
    let endpoint = config.endpoint.clone();
    Ok(match config.kind {
        ProviderKind::Anthropic => Arc::new(AnthropicClient::new(endpoint, vault)?),
        ProviderKind::OpenAi => Arc::new(OpenAiClient::new(endpoint, vault)?),
        ProviderKind::Gemini => Arc::new(GeminiClient::new(endpoint, vault)?),
        ProviderKind::Ollama => Arc::new(OllamaClient::new(endpoint)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::MemoryVault;
    use kage_core_router::ProviderLocality;

    #[test]
    fn chat_request_drops_blank_system_prompt() {
        let req = ChatRequest::new("  ", "oi");
        assert_eq!(req.system, None);
        assert_eq!(req.messages, vec![ChatMessage::user("oi")]);
    }

    #[test]
    fn provider_config_deserializes_without_any_default_model() {
        let cfg: LlmProviderConfig = serde_json::from_value(serde_json::json!({
            "kind": "anthropic",
            "provider_id": "anthropic",
            "base_url": "https://api.example.invalid",
            "model": "modelo-falso-1",
        }))
        .unwrap();
        assert_eq!(cfg.endpoint.timeout_ms, DEFAULT_TIMEOUT_MS);
        assert_eq!(cfg.endpoint.secret_name, None);

        let mut openai = serde_json::json!({
            "kind": "openai",
            "provider_id": "openai",
            "base_url": "https://api.example.invalid",
            "model": "modelo-falso-2",
        });
        let parsed: LlmProviderConfig = serde_json::from_value(openai.clone()).unwrap();
        assert_eq!(parsed.kind, ProviderKind::OpenAi);

        openai.as_object_mut().unwrap().remove("model");
        let missing_model = serde_json::from_value::<LlmProviderConfig>(openai);
        let err = missing_model.unwrap_err().to_string();
        assert!(err.contains("model"), "modelo é obrigatório: {err}");
    }

    #[test]
    fn build_provider_picks_locality_per_kind() {
        let vault: Arc<dyn SecretVault> = Arc::new(MemoryVault::default());
        let cases = [
            (ProviderKind::Anthropic, ProviderLocality::CloudApi),
            (ProviderKind::OpenAi, ProviderLocality::CloudApi),
            (ProviderKind::Gemini, ProviderLocality::CloudApi),
            (ProviderKind::Ollama, ProviderLocality::OnDeviceLocalModel),
        ];
        for (kind, locality) in cases {
            let cfg = LlmProviderConfig {
                kind,
                endpoint: LlmEndpoint::new("p", "http://127.0.0.1:9", "modelo-falso"),
            };
            let provider = build_provider(&cfg, vault.clone()).unwrap();
            assert_eq!(provider.locality(), locality, "{kind:?}");
            assert_eq!(provider.provider_id(), "p");
        }
    }
}
