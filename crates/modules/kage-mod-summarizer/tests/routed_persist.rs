//! Summarizer com clientes LLM roteados (servidor HTTP local, cofre em memória) e persistência
//! real via `SqliteSessionStore` num diretório temporário.

use std::sync::Arc;

use chrono::Utc;
use kage_core_bus::{CaptureMode, SecretKey, SessionMetadata};
use kage_core_router::{
    PrivacyProfile, ProviderFailure, ResilientRouter, RetryPolicy, RouteDomain, RoutePolicy,
};
use kage_core_storage::{RuntimeMode, SessionStore, SqliteSessionStore, WorkspacePaths};
use kage_mod_llm::test_support::{MemoryVault, MockResponse, MockServer};
use kage_mod_llm::{AnthropicClient, DynChatProvider, LlmEndpoint, OllamaClient, OpenAiClient};
use kage_mod_summarizer::llm::SAMPLE_JSON;
use kage_mod_summarizer::{
    summarize_and_persist, ChatRouter, PersistSummaryError, RoutedLlmClient, SummarizerEngine,
    SummaryRequest, TemplateSummarizer,
};
use uuid::Uuid;

const FAKE_KEY: &str = "fake-key-summarizer-0001";

fn openai_reply() -> String {
    serde_json::json!({
        "choices": [{"index": 0, "message": {"role": "assistant", "content": SAMPLE_JSON}}]
    })
    .to_string()
}

fn ollama_reply() -> String {
    serde_json::json!({"message": {"role": "assistant", "content": SAMPLE_JSON}, "done": true})
        .to_string()
}

fn policy(candidates: &[&str]) -> RoutePolicy {
    RoutePolicy {
        privacy_profile: PrivacyProfile::HybridWithLocalFallback,
        candidates: candidates.iter().map(|s| s.to_string()).collect(),
        // Sem retry nem espera: o teste fica rápido e determinístico.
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

fn engine(providers: Vec<DynChatProvider>, candidates: &[&str]) -> TemplateSummarizer {
    let router: Arc<ChatRouter> = Arc::new(ResilientRouter::new(providers, None, RouteDomain::Llm));
    let client = RoutedLlmClient::new(router, policy(candidates)).with_generation(Some(0.2), None);
    TemplateSummarizer::new(Arc::new(client))
}

fn request() -> SummaryRequest {
    SummaryRequest {
        template_id: "executive-minutes".into(),
        metadata: SessionMetadata {
            title: Some("Planejamento trimestral".into()),
            attendees: vec!["Ana".into()],
            ..SessionMetadata::default()
        },
        started_at: Some(Utc::now()),
        manual_notes_md: None,
        transcript_text: "Precisamos revisar o plano de contingência.".into(),
        output_language: "pt-BR".into(),
    }
}

/// Anthropic + OpenAI apontando para servidores locais, com as duas chaves no cofre.
fn anthropic_and_openai(
    anthropic: &MockServer,
    openai: &MockServer,
    vault: Arc<MemoryVault>,
) -> Vec<DynChatProvider> {
    vec![
        Arc::new(
            AnthropicClient::new(
                LlmEndpoint::new("anthropic", anthropic.base_url(), "modelo-falso-a"),
                vault.clone(),
            )
            .unwrap(),
        ),
        Arc::new(
            OpenAiClient::new(
                LlmEndpoint::new("openai", openai.base_url(), "modelo-falso-o"),
                vault,
            )
            .unwrap(),
        ),
    ]
}

fn vault_with_both_keys() -> Arc<MemoryVault> {
    let vault = MemoryVault::with_llm_key("anthropic", FAKE_KEY);
    vault.put(SecretKey::LlmApiKey("openai".into()), FAKE_KEY);
    Arc::new(vault)
}

#[tokio::test]
async fn summary_fails_over_from_anthropic_to_openai() {
    let anthropic = MockServer::fixed(MockResponse::json(503, r#"{"error":"overloaded"}"#));
    let openai = MockServer::fixed(MockResponse::json(200, openai_reply()));
    let providers = anthropic_and_openai(&anthropic, &openai, vault_with_both_keys());
    let out = engine(providers, &["anthropic", "openai"])
        .summarize(&request())
        .await
        .unwrap();
    assert!(out.markdown.contains("Planejamento trimestral"));
    assert!(out.markdown.to_lowercase().contains("auditoria fiscal"));
    assert_eq!(anthropic.request_count(), 1, "Anthropic tentado primeiro");
    assert_eq!(openai.request_count(), 1, "failover para a OpenAI");
    // Quem respondeu depois do failover aparece na saída e no frontmatter.
    assert_eq!(out.provider_used, "openai");
    assert!(
        out.markdown.contains("\nprovider: openai\n"),
        "{}",
        out.markdown
    );
    // O prompt do summarizer chegou à OpenAI com o sistema e a transcrição delimitada.
    let body = openai.requests()[0].json();
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(body["messages"][1]["content"]
        .as_str()
        .unwrap()
        .contains("<<<TRANSCRIÇÃO>>>"));
}

#[tokio::test]
async fn missing_anthropic_key_fails_over_without_calling_it() {
    let anthropic = MockServer::fixed(MockResponse::json(200, "{}"));
    let openai = MockServer::fixed(MockResponse::json(200, openai_reply()));
    // Só a chave da OpenAI no cofre: Anthropic falha com `Auth` antes de qualquer HTTP.
    let vault = Arc::new(MemoryVault::with_llm_key("openai", FAKE_KEY));
    let providers = anthropic_and_openai(&anthropic, &openai, vault);
    let out = engine(providers, &["anthropic", "openai"])
        .summarize(&request())
        .await
        .unwrap();
    assert!(out.markdown.to_lowercase().contains("auditoria fiscal"));
    assert_eq!(anthropic.request_count(), 0);
    assert_eq!(openai.request_count(), 1);
}

#[tokio::test]
async fn non_retryable_failure_keeps_its_classification() {
    let anthropic = MockServer::fixed(MockResponse::json(400, r#"{"error":"bad request"}"#));
    let openai = MockServer::fixed(MockResponse::json(200, openai_reply()));
    let providers = anthropic_and_openai(&anthropic, &openai, vault_with_both_keys());
    let err = engine(providers, &["anthropic", "openai"])
        .summarize(&request())
        .await
        .unwrap_err();
    assert!(matches!(err, ProviderFailure::InvalidRequest(_)), "{err:?}");
    assert!(!err.to_string().contains(FAKE_KEY));
    assert_eq!(openai.request_count(), 0, "400 não aciona failover");
}

fn temp_store(root: &std::path::Path) -> SqliteSessionStore {
    SqliteSessionStore::open(WorkspacePaths::from_root(
        RuntimeMode::Portable,
        root.to_path_buf(),
    ))
    .unwrap()
}

async fn new_session(store: &SqliteSessionStore) -> (Uuid, std::path::PathBuf) {
    let id = Uuid::new_v4();
    let dir = store
        .create_session(
            id,
            CaptureMode::MeetingDualTrack,
            Utc::now(),
            &request().metadata,
        )
        .await
        .unwrap();
    (id, dir)
}

#[tokio::test]
async fn summarize_and_persist_writes_summary_md_and_indexes_it() {
    let root = tempfile::tempdir().unwrap();
    let store = temp_store(root.path());
    let (id, dir) = new_session(&store).await;
    assert!(store.search_fts("auditoria", 10).await.unwrap().is_empty());

    let ollama = MockServer::fixed(MockResponse::json(200, ollama_reply()));
    let local: DynChatProvider = Arc::new(
        OllamaClient::new(LlmEndpoint::new(
            "ollama_local",
            ollama.base_url(),
            "modelo-falso-local",
        ))
        .unwrap(),
    );
    let engine = engine(vec![local], &["ollama_local"]);

    let persisted = summarize_and_persist(&engine, &store, id, &request())
        .await
        .unwrap();
    assert_eq!(persisted.session_id, id);
    assert_eq!(persisted.template_id, "executive-minutes");
    assert_eq!(persisted.provider_used, "ollama_local");

    let on_disk = std::fs::read_to_string(dir.join("summary.md")).unwrap();
    assert_eq!(on_disk, persisted.markdown);
    assert!(on_disk.contains("template_id: executive-minutes"));
    assert_eq!(
        persisted.sha256,
        kage_core_storage::sha256_file(&dir.join("summary.md")).unwrap()
    );

    let hits = store.search_fts("auditoria", 10).await.unwrap();
    assert_eq!(hits.len(), 1, "a busca acha um termo do resumo");
    assert_eq!(hits[0].session_id, id);
}

#[tokio::test]
async fn llm_failure_persists_nothing() {
    let root = tempfile::tempdir().unwrap();
    let store = temp_store(root.path());
    let (id, dir) = new_session(&store).await;

    let anthropic = MockServer::fixed(MockResponse::json(500, r#"{"error":"boom"}"#));
    let openai = MockServer::fixed(MockResponse::json(502, r#"{"error":"bad gateway"}"#));
    let providers = anthropic_and_openai(&anthropic, &openai, vault_with_both_keys());
    let engine = engine(providers, &["anthropic", "openai"]);

    let err = summarize_and_persist(&engine, &store, id, &request())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            PersistSummaryError::Summarize(ProviderFailure::Transient(_))
        ),
        "{err:?}"
    );
    assert!(!dir.join("summary.md").exists(), "nada no disco");
    assert!(
        store.search_fts("auditoria", 10).await.unwrap().is_empty(),
        "nada no índice"
    );
    assert_eq!(anthropic.request_count(), 1);
    assert_eq!(openai.request_count(), 1);
}

#[tokio::test]
async fn malformed_llm_json_persists_nothing() {
    let root = tempfile::tempdir().unwrap();
    let store = temp_store(root.path());
    let (id, dir) = new_session(&store).await;

    // O provedor responde 200, mas o conteúdo não é o JSON que o template espera.
    let ollama = MockServer::fixed(MockResponse::json(
        200,
        serde_json::json!({"message": {"content": "auditoria sem JSON"}}).to_string(),
    ));
    let local: DynChatProvider = Arc::new(
        OllamaClient::new(LlmEndpoint::new("ollama_local", ollama.base_url(), "m")).unwrap(),
    );
    let err = summarize_and_persist(
        &engine(vec![local], &["ollama_local"]),
        &store,
        id,
        &request(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, PersistSummaryError::Summarize(_)), "{err:?}");
    assert!(!dir.join("summary.md").exists());
    assert!(store.search_fts("auditoria", 10).await.unwrap().is_empty());
}
