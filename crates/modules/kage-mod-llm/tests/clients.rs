//! Clientes LLM contra um servidor HTTP local (sem rede real) e um cofre em memória.

use std::sync::Arc;
use std::time::Duration;

use kage_core_bus::{SecretKey, SecretVault};
use kage_core_router::{
    PrivacyProfile, ProviderFailure, ProviderLocality, ResilientRouter, RetryPolicy, RouteDomain,
    RoutePolicy, RoutedProvider,
};
use kage_mod_llm::test_support::{
    FailingVault, MemoryVault, MockResponse, MockServer, RecordedRequest,
};
use kage_mod_llm::{
    build_provider, AnthropicClient, ChatRequest, ChatResponse, DynChatProvider, GeminiClient,
    LlmConfigError, LlmEndpoint, LlmProviderConfig, OllamaClient, OpenAiClient, ProviderKind,
    ANTHROPIC_VERSION, MAX_RESPONSE_BYTES,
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

/// Chave que o cliente mandou no pedido (qualquer um dos três cabeçalhos).
fn echoed_key(req: &RecordedRequest) -> String {
    req.header("x-api-key")
        .or(req.header("x-goog-api-key"))
        .or(req.header("authorization"))
        .unwrap_or_default()
        .trim_start_matches("Bearer ")
        .to_string()
}

fn assert_no_key(err: &ProviderFailure, context: &str) {
    let display = err.to_string();
    let debug = format!("{err:?}");
    assert!(!display.contains(FAKE_KEY), "{context}: {display}");
    assert!(!debug.contains(FAKE_KEY), "{context}: {debug}");
    assert!(display.contains("[REDACTED]"), "{context}: {display}");
}

#[tokio::test]
async fn api_key_never_appears_in_error_display_or_debug() {
    // O servidor ecoa no corpo do 401 a chave recebida (pior caso).
    let server = MockServer::start(|req| {
        let echoed = echoed_key(req);
        MockResponse::json(
            401,
            format!(r#"{{"error":{{"message":"Incorrect API key provided: {echoed}"}}}}"#),
        )
    });
    for kind in cloud_kinds() {
        let c = client(kind, &server);
        let err = c.execute(&request()).await.unwrap_err();
        assert!(matches!(err, ProviderFailure::Auth(_)), "{kind:?}: {err:?}");
        assert_no_key(&err, &format!("{kind:?}"));
    }
    // A chave chegou mesmo ao servidor: a redação é que a escondeu.
    assert_eq!(server.request_count(), 3);
}

#[tokio::test]
async fn key_echoed_in_wrongly_typed_field_is_redacted_from_parse_error() {
    // 200 com a chave num campo de tipo errado: o erro do serde_json repete o valor recebido.
    // O Ollama fica de fora: não tem chave (não há segredo a vazar).
    for (kind, field) in [
        (ProviderKind::Anthropic, "content"),
        (ProviderKind::OpenAi, "choices"),
        (ProviderKind::Gemini, "candidates"),
    ] {
        let server = MockServer::start(move |req| {
            MockResponse::json(200, format!(r#"{{"{field}":"{}"}}"#, echoed_key(req)))
        });
        let err = client(kind, &server).execute(&request()).await.unwrap_err();
        assert!(
            matches!(&err, ProviderFailure::Transient(m) if m.contains("malformada")),
            "{kind:?}: {err:?}"
        );
        assert_no_key(&err, &format!("{kind:?}/{field}"));
    }
}

#[tokio::test]
async fn key_with_surrounding_whitespace_is_trimmed_and_still_redacted() {
    let server = MockServer::start(|req| {
        MockResponse::json(401, format!(r#"{{"error":"bad key {}"}}"#, echoed_key(req)))
    });
    let vault = Arc::new(MemoryVault::with_llm_key(
        "anthropic",
        &format!("  {FAKE_KEY}\n"),
    ));
    let c = AnthropicClient::new(endpoint("anthropic", &server), vault).unwrap();
    let err = c.execute(&request()).await.unwrap_err();
    assert_eq!(server.requests()[0].header("x-api-key"), Some(FAKE_KEY));
    assert_no_key(&err, "chave com quebra de linha");
}

#[tokio::test]
async fn locked_or_failing_vault_is_auth_without_backend_text_or_request() {
    let server = MockServer::fixed(MockResponse::json(200, OPENAI_OK));
    for vault in [
        FailingVault::Locked,
        FailingVault::Backend("detalhe-interno-do-backend".into()),
    ] {
        let c = OpenAiClient::new(endpoint("openai", &server), Arc::new(vault)).unwrap();
        let err = c.execute(&request()).await.unwrap_err();
        assert!(matches!(err, ProviderFailure::Auth(_)), "{err:?}");
        assert!(err.to_string().contains("llm.openai.api_key"), "{err}");
        assert!(!format!("{err:?}").contains("detalhe-interno"), "{err:?}");
    }
    assert_eq!(server.request_count(), 0);
}

#[tokio::test]
async fn keyed_clients_refuse_plain_http_outside_loopback() {
    for kind in cloud_kinds() {
        let cfg = LlmProviderConfig {
            kind,
            endpoint: LlmEndpoint::new("p", "http://api.example.invalid", "modelo-falso"),
        };
        let err = build_provider(&cfg, vault_with("p")).err();
        assert!(
            matches!(&err, Some(LlmConfigError::InvalidBaseUrl(m)) if m.contains("https")),
            "{kind:?}: {err:?}"
        );
    }
    // Sem chave, o Ollama aceita http num host da rede (e vira CloudApi).
    let cfg = LlmProviderConfig {
        kind: ProviderKind::Ollama,
        endpoint: LlmEndpoint::new("o", "http://192.168.0.10:11434", "m"),
    };
    let ollama = build_provider(&cfg, vault_with("p")).unwrap();
    assert_eq!(ollama.locality(), ProviderLocality::CloudApi);
}

#[tokio::test]
async fn response_above_size_cap_is_transient_error() {
    let server = MockServer::fixed(MockResponse::json(200, "x".repeat(MAX_RESPONSE_BYTES + 1)));
    let err = client(ProviderKind::Ollama, &server)
        .execute(&request())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, ProviderFailure::Transient(m) if m.contains("acima de")),
        "{err:?}"
    );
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
async fn airgapped_router_never_calls_ollama_cloud_model() {
    // Ollama no loopback, mas com modelo "cloud": o daemon o repassaria para fora.
    let cloud = MockServer::fixed(MockResponse::json(200, OLLAMA_OK));
    let local = MockServer::fixed(MockResponse::json(200, OLLAMA_OK));
    let providers: Vec<DynChatProvider> = vec![
        Arc::new(
            OllamaClient::new(LlmEndpoint::new(
                "ollama_cloud",
                cloud.base_url(),
                "gpt-oss:120b-cloud",
            ))
            .unwrap(),
        ),
        Arc::new(
            OllamaClient::new(LlmEndpoint::new(
                "ollama_local",
                local.base_url(),
                "modelo-falso:7b",
            ))
            .unwrap(),
        ),
    ];
    let router = ResilientRouter::new(providers, None, RouteDomain::Llm);

    let only_cloud = router
        .execute(
            &request(),
            &policy(PrivacyProfile::AirGappedLocalOnly, &["ollama_cloud"]),
        )
        .await;
    assert!(only_cloud.is_err(), "nenhum candidato local elegível");

    let out = router
        .execute(
            &request(),
            &policy(
                PrivacyProfile::AirGappedLocalOnly,
                &["ollama_cloud", "ollama_local"],
            ),
        )
        .await
        .unwrap();
    assert_eq!(out.provider_id, "ollama_local");
    assert_eq!(cloud.request_count(), 0, "modelo cloud nunca chamado");
    assert_eq!(local.request_count(), 1);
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
