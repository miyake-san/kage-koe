//! Clientes LLM contra um servidor HTTP local (sem rede real) e um cofre em memória.

use std::sync::Arc;
use std::time::Duration;

use kage_core_bus::{SecretKey, SecretVault};
use kage_core_router::{
    PrivacyProfile, ProviderFailure, ProviderLocality, ResilientRouter, RetryPolicy, RouteDomain,
    RoutePolicy, RoutedProvider,
};
use kage_mod_llm::test_support::{MemoryVault, MockResponse, MockServer};
use kage_mod_llm::{
    build_provider, AnthropicClient, ChatRequest, ChatResponse, DynChatProvider, GeminiClient,
    LlmEndpoint, LlmProviderConfig, OllamaClient, OpenAiClient, ProviderKind, ANTHROPIC_VERSION,
};

/// Chave falsa; nenhum teste usa chave real.
const FAKE_KEY: &str = "fake-key-0123456789-abcdef";

const ANTHROPIC_OK: &str = r#"{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"resposta anthropic"}],"stop_reason":"end_turn"}"#;
const OPENAI_OK: &str = r#"{"id":"c1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"resposta openai"},"finish_reason":"stop"}]}"#;
const GEMINI_OK: &str = r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"resposta gemini"}]},"finishReason":"STOP"}]}"#;
const OLLAMA_OK: &str =
    r#"{"model":"m","message":{"role":"assistant","content":"resposta ollama"},"done":true}"#;

fn vault_with(provider: &str) -> Arc<MemoryVault> {
    Arc::new(MemoryVault::with_llm_key(provider, FAKE_KEY))
}

fn endpoint(id: &str, server: &MockServer) -> LlmEndpoint {
    LlmEndpoint::new(id, server.base_url(), "modelo-falso-1")
}

fn request() -> ChatRequest {
    ChatRequest::new("prompt de sistema", "prompt do usuário").with_temperature(Some(0.2))
}

/// Cliente de cada família com a chave `FAKE_KEY` no cofre, apontando para `server`.
fn client(kind: ProviderKind, server: &MockServer) -> DynChatProvider {
    let name = kind.default_secret_name().unwrap_or("ollama");
    let cfg = LlmProviderConfig {
        kind,
        endpoint: endpoint(name, server),
    };
    build_provider(&cfg, vault_with(name)).unwrap()
}

fn cloud_kinds() -> [ProviderKind; 3] {
    [
        ProviderKind::Anthropic,
        ProviderKind::OpenAi,
        ProviderKind::Gemini,
    ]
}

fn all_kinds() -> [ProviderKind; 4] {
    [
        ProviderKind::Anthropic,
        ProviderKind::OpenAi,
        ProviderKind::Gemini,
        ProviderKind::Ollama,
    ]
}

#[tokio::test]
async fn anthropic_calls_messages_api_with_key_header() {
    let server = MockServer::fixed(MockResponse::json(200, ANTHROPIC_OK));
    let c = AnthropicClient::new(endpoint("anthropic", &server), vault_with("anthropic")).unwrap();
    let out = c.execute(&request()).await.unwrap();
    assert_eq!(out.text, "resposta anthropic");
    assert_eq!(out.provider_id, "anthropic");
    assert_eq!(out.model, "modelo-falso-1");

    let req = &server.requests()[0];
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/v1/messages");
    assert_eq!(req.header("x-api-key"), Some(FAKE_KEY));
    assert_eq!(req.header("anthropic-version"), Some(ANTHROPIC_VERSION));
    assert_eq!(req.header("content-type"), Some("application/json"));
    assert_eq!(req.header("authorization"), None);
    let body = req.json();
    assert_eq!(body["model"], "modelo-falso-1");
    assert_eq!(body["system"], "prompt de sistema");
    assert_eq!(body["messages"][0]["content"], "prompt do usuário");
}

#[tokio::test]
async fn openai_calls_chat_completions_with_bearer() {
    let server = MockServer::fixed(MockResponse::json(200, OPENAI_OK));
    let c = OpenAiClient::new(endpoint("openai", &server), vault_with("openai")).unwrap();
    let out = c.execute(&request()).await.unwrap();
    assert_eq!(out.text, "resposta openai");

    let req = &server.requests()[0];
    assert_eq!(req.target, "/v1/chat/completions");
    assert_eq!(
        req.header("authorization"),
        Some(format!("Bearer {FAKE_KEY}").as_str())
    );
    let body = req.json();
    assert_eq!(body["model"], "modelo-falso-1");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["content"], "prompt do usuário");
}

#[tokio::test]
async fn gemini_calls_generate_content_with_header_key_never_in_url() {
    let server = MockServer::fixed(MockResponse::json(200, GEMINI_OK));
    let c = GeminiClient::new(endpoint("gemini", &server), vault_with("gemini")).unwrap();
    let out = c.execute(&request()).await.unwrap();
    assert_eq!(out.text, "resposta gemini");

    let req = &server.requests()[0];
    assert_eq!(req.target, "/v1beta/models/modelo-falso-1:generateContent");
    assert!(!req.target.contains(FAKE_KEY), "a chave nunca vai na URL");
    assert_eq!(req.header("x-goog-api-key"), Some(FAKE_KEY));
    let body = req.json();
    assert_eq!(
        body["systemInstruction"]["parts"][0]["text"],
        "prompt de sistema"
    );
    assert_eq!(body["contents"][0]["parts"][0]["text"], "prompt do usuário");
}

#[tokio::test]
async fn ollama_calls_api_chat_locally_without_auth() {
    let server = MockServer::fixed(MockResponse::json(200, OLLAMA_OK));
    let c = OllamaClient::new(endpoint("ollama_local", &server)).unwrap();
    assert_eq!(c.locality(), ProviderLocality::OnDeviceLocalModel);
    let out = c.execute(&request()).await.unwrap();
    assert_eq!(out.text, "resposta ollama");

    let req = &server.requests()[0];
    assert_eq!(req.target, "/api/chat");
    assert_eq!(req.header("authorization"), None);
    let body = req.json();
    assert_eq!(body["stream"], false);
    assert_eq!(body["model"], "modelo-falso-1");
}

#[tokio::test]
async fn key_is_read_from_vault_on_every_call() {
    let server = MockServer::fixed(MockResponse::json(200, OPENAI_OK));
    let vault = vault_with("openai");
    let c = OpenAiClient::new(endpoint("openai", &server), vault.clone()).unwrap();
    c.execute(&request()).await.unwrap();
    vault.put(
        SecretKey::LlmApiKey("openai".into()),
        "fake-key-rotacionada",
    );
    c.execute(&request()).await.unwrap();
    let seen: Vec<_> = server
        .requests()
        .iter()
        .map(|r| r.header("authorization").unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        seen,
        vec![
            format!("Bearer {FAKE_KEY}"),
            "Bearer fake-key-rotacionada".to_string()
        ]
    );
}

#[tokio::test]
async fn custom_secret_name_is_used() {
    let server = MockServer::fixed(MockResponse::json(200, OPENAI_OK));
    let c = OpenAiClient::new(
        endpoint("openrouter", &server).with_secret_name("openrouter"),
        vault_with("openrouter"),
    )
    .unwrap();
    assert_eq!(
        c.execute(&request()).await.unwrap().provider_id,
        "openrouter"
    );
}

#[tokio::test]
async fn missing_key_is_auth_failure_without_any_request() {
    for kind in cloud_kinds() {
        let server = MockServer::fixed(MockResponse::json(200, OPENAI_OK));
        let cfg = LlmProviderConfig {
            kind,
            endpoint: endpoint("p", &server),
        };
        let empty: Arc<dyn SecretVault> = Arc::new(MemoryVault::default());
        let c = build_provider(&cfg, empty).unwrap();
        let err = c.execute(&request()).await.unwrap_err();
        assert!(matches!(err, ProviderFailure::Auth(_)), "{kind:?}: {err:?}");
        assert!(
            err.to_string().contains("llm."),
            "cita a conta do cofre: {err}"
        );
        assert_eq!(server.request_count(), 0, "{kind:?}: sem chave, sem HTTP");
    }
}

#[tokio::test]
async fn api_key_never_appears_in_error_display_or_debug() {
    // O servidor ecoa a chave recebida no corpo do 401 e num cabeçalho (pior caso).
    let server = MockServer::start(|req| {
        let echoed = req
            .header("x-api-key")
            .or(req.header("x-goog-api-key"))
            .or(req.header("authorization"))
            .unwrap_or_default()
            .to_string();
        MockResponse::json(
            401,
            format!(r#"{{"error":{{"message":"Incorrect API key provided: {echoed}"}}}}"#),
        )
        .with_header("x-echo", &echoed)
    });
    for kind in cloud_kinds() {
        let c = client(kind, &server);
        let err = c.execute(&request()).await.unwrap_err();
        assert!(matches!(err, ProviderFailure::Auth(_)), "{kind:?}: {err:?}");
        let display = err.to_string();
        let debug = format!("{err:?}");
        assert!(!display.contains(FAKE_KEY), "{kind:?}: {display}");
        assert!(!debug.contains(FAKE_KEY), "{kind:?}: {debug}");
        assert!(display.contains("[REDACTED]"), "{kind:?}: {display}");
    }
    // A chave chegou mesmo ao servidor: a redação é que a escondeu.
    assert_eq!(server.request_count(), 3);
}

#[tokio::test]
async fn client_debug_never_shows_the_key() {
    let server = MockServer::fixed(MockResponse::json(200, ANTHROPIC_OK));
    let anthropic =
        AnthropicClient::new(endpoint("anthropic", &server), vault_with("anthropic")).unwrap();
    anthropic.execute(&request()).await.unwrap();
    let openai = OpenAiClient::new(endpoint("openai", &server), vault_with("openai")).unwrap();
    let gemini = GeminiClient::new(endpoint("gemini", &server), vault_with("gemini")).unwrap();
    for dbg in [
        format!("{anthropic:?}"),
        format!("{openai:?}"),
        format!("{gemini:?}"),
    ] {
        assert!(!dbg.contains(FAKE_KEY), "{dbg}");
        assert!(dbg.contains("modelo-falso-1"), "{dbg}");
    }
}

#[tokio::test]
async fn malformed_success_body_is_transient_error_not_panic() {
    let bodies = [
        "isto não é JSON",
        "{}",
        r#"{"content":"x","choices":7,"candidates":null,"message":[]}"#,
        "",
    ];
    for body in bodies {
        let server = MockServer::fixed(MockResponse::json(200, body));
        for kind in all_kinds() {
            let err = client(kind, &server).execute(&request()).await.unwrap_err();
            assert!(
                matches!(&err, ProviderFailure::Transient(m) if m.contains("malformada")),
                "{kind:?} com corpo {body:?}: {err:?}"
            );
        }
    }
}

#[tokio::test]
async fn http_errors_are_classified_by_from_http_status() {
    for kind in all_kinds() {
        let server = MockServer::fixed(
            MockResponse::json(429, r#"{"error":"slow down"}"#).with_header("Retry-After", "7"),
        );
        let err = client(kind, &server).execute(&request()).await.unwrap_err();
        match err {
            ProviderFailure::RateLimited { retry_after, .. } => {
                assert_eq!(retry_after, Some(Duration::from_secs(7)), "{kind:?}")
            }
            other => panic!("{kind:?}: esperado RateLimited, obtido {other:?}"),
        }

        for (status, expect_auth) in [(401, true), (403, true)] {
            let server = MockServer::fixed(MockResponse::json(status, "{}"));
            let err = client(kind, &server).execute(&request()).await.unwrap_err();
            assert_eq!(
                matches!(err, ProviderFailure::Auth(_)),
                expect_auth,
                "{kind:?} {status}"
            );
        }
        for status in [500, 502, 503, 529] {
            let server = MockServer::fixed(MockResponse::json(status, r#"{"error":"overloaded"}"#));
            let err = client(kind, &server).execute(&request()).await.unwrap_err();
            assert!(
                matches!(&err, ProviderFailure::Transient(m) if m.contains(&status.to_string())),
                "{kind:?} {status}: {err:?}"
            );
        }
        let server = MockServer::fixed(MockResponse::json(400, r#"{"error":"bad"}"#));
        let err = client(kind, &server).execute(&request()).await.unwrap_err();
        assert!(
            matches!(err, ProviderFailure::InvalidRequest(_)),
            "{kind:?}"
        );
    }
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let target = MockServer::fixed(MockResponse::json(200, ANTHROPIC_OK));
    let redirect = MockServer::fixed(
        MockResponse::json(307, "")
            .with_header("Location", &format!("{}/v1/messages", target.base_url())),
    );
    let err = client(ProviderKind::Anthropic, &redirect)
        .execute(&request())
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderFailure::InvalidRequest(_)), "{err:?}");
    assert_eq!(
        target.request_count(),
        0,
        "a chave não segue o redirecionamento"
    );
}

#[tokio::test]
async fn timeout_is_transient() {
    let server = MockServer::fixed(
        MockResponse::json(200, OLLAMA_OK).with_delay(Duration::from_millis(1_500)),
    );
    let c = OllamaClient::new(
        endpoint("ollama_local", &server).with_timeout(Duration::from_millis(200)),
    )
    .unwrap();
    let err = c.execute(&request()).await.unwrap_err();
    assert!(
        matches!(&err, ProviderFailure::Transient(m) if m.contains("tempo esgotado")),
        "{err:?}"
    );
}

#[tokio::test]
async fn connection_refused_is_transient() {
    // Porta de um listener já fechado: conexão recusada.
    let base = {
        let server = MockServer::fixed(MockResponse::json(200, OLLAMA_OK));
        server.base_url()
    };
    let c = OllamaClient::new(LlmEndpoint::new("ollama_local", base, "m")).unwrap();
    let err = c.execute(&request()).await.unwrap_err();
    assert!(matches!(err, ProviderFailure::Transient(_)), "{err:?}");
}

fn policy(privacy: PrivacyProfile, candidates: &[&str]) -> RoutePolicy {
    RoutePolicy {
        privacy_profile: privacy,
        candidates: candidates.iter().map(|s| s.to_string()).collect(),
        retry: RetryPolicy {
            max_retries: 0,
            base_backoff_ms: 0,
            cap_backoff_ms: 0,
            max_inline_retry_after_ms: 0,
        },
        durable: false,
        domain: RouteDomain::Llm,
    }
}

#[tokio::test]
async fn airgapped_router_only_reaches_ollama() {
    let anthropic = MockServer::fixed(MockResponse::json(200, ANTHROPIC_OK));
    let openai = MockServer::fixed(MockResponse::json(200, OPENAI_OK));
    let gemini = MockServer::fixed(MockResponse::json(200, GEMINI_OK));
    let ollama = MockServer::fixed(MockResponse::json(200, OLLAMA_OK));
    let providers: Vec<Arc<dyn RoutedProvider<ChatRequest, ChatResponse>>> = vec![
        client(ProviderKind::Anthropic, &anthropic),
        client(ProviderKind::OpenAi, &openai),
        client(ProviderKind::Gemini, &gemini),
        client(ProviderKind::Ollama, &ollama),
    ];
    let router = ResilientRouter::new(providers, None, RouteDomain::Llm);
    let chain = ["anthropic", "openai", "gemini", "ollama"];

    let out = router
        .execute(
            &request(),
            &policy(PrivacyProfile::AirGappedLocalOnly, &chain),
        )
        .await
        .unwrap();
    assert_eq!(out.provider_id, "ollama");
    assert_eq!(anthropic.request_count(), 0);
    assert_eq!(openai.request_count(), 0);
    assert_eq!(gemini.request_count(), 0);
    assert_eq!(ollama.request_count(), 1);

    // No modo híbrido a ordem da cadeia vale: o primeiro cloud responde.
    let out = router
        .execute(
            &request(),
            &policy(PrivacyProfile::HybridWithLocalFallback, &chain),
        )
        .await
        .unwrap();
    assert_eq!(out.provider_id, "anthropic");
}

#[tokio::test]
async fn router_fails_over_from_anthropic_5xx_to_openai() {
    let anthropic = MockServer::fixed(MockResponse::json(503, r#"{"error":"overloaded"}"#));
    let openai = MockServer::fixed(MockResponse::json(200, OPENAI_OK));
    let providers: Vec<DynChatProvider> = vec![
        client(ProviderKind::Anthropic, &anthropic),
        client(ProviderKind::OpenAi, &openai),
    ];
    let router = ResilientRouter::new(providers, None, RouteDomain::Llm);
    let out = router
        .execute(
            &request(),
            &policy(
                PrivacyProfile::HybridWithLocalFallback,
                &["anthropic", "openai"],
            ),
        )
        .await
        .unwrap();
    assert_eq!(out.text, "resposta openai");
    assert_eq!(anthropic.request_count(), 1);
    assert_eq!(openai.request_count(), 1);
}
