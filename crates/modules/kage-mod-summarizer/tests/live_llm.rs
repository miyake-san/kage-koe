//! Teste manual com provedor real (rede e Keychain): fica `#[ignore]` e só o mantenedor roda.
//!
//! Configuração por variáveis de ambiente (nenhum valor de chave passa por elas):
//! - `KAGE_LLM_KIND`: `anthropic`, `openai`, `gemini` ou `ollama`;
//! - `KAGE_LLM_BASE_URL`: raiz da API (ex.: `https://api.anthropic.com`);
//! - `KAGE_LLM_MODEL`: id do modelo (obrigatório; não há modelo padrão).
//!
//! A chave é lida do Keychain pelo `OsKeyringVault`, no service `dev.miyake.kagekoe` (o padrão
//! do `VaultConfig`) e na conta `llm.<provedor>.api_key` (`llm.anthropic.api_key`,
//! `llm.openai.api_key` ou `llm.gemini.api_key`). O próprio mantenedor a grava antes. O Ollama
//! não usa chave.

use std::sync::Arc;

use chrono::Utc;
use kage_core_bus::{SecretVault, SessionMetadata};
use kage_core_router::{PrivacyProfile, ResilientRouter, RetryPolicy, RouteDomain, RoutePolicy};
use kage_core_storage::vault::{OsKeyringVault, VaultConfig};
use kage_mod_llm::{build_provider, LlmEndpoint, LlmProviderConfig, ProviderKind};
use kage_mod_summarizer::{
    ChatRouter, RoutedLlmClient, SummarizerEngine, SummaryRequest, TemplateSummarizer,
};

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("defina {name}"))
}

#[tokio::test]
#[ignore = "chama um provedor LLM real e lê o Keychain; o mantenedor roda"]
async fn live_summary_with_real_provider() {
    let kind: ProviderKind =
        serde_json::from_value(serde_json::Value::String(env("KAGE_LLM_KIND")))
            .expect("KAGE_LLM_KIND: anthropic | openai | gemini | ollama");
    let provider_id = kind.default_secret_name().unwrap_or("ollama").to_string();
    let config = LlmProviderConfig {
        kind,
        endpoint: LlmEndpoint::new(
            provider_id.clone(),
            env("KAGE_LLM_BASE_URL"),
            env("KAGE_LLM_MODEL"),
        ),
    };
    let vault: Arc<dyn SecretVault> =
        Arc::new(OsKeyringVault::new(VaultConfig::default().keyring_service));
    let provider = build_provider(&config, vault).expect("configuração válida");
    let router: Arc<ChatRouter> =
        Arc::new(ResilientRouter::new(vec![provider], None, RouteDomain::Llm));
    let policy = RoutePolicy {
        privacy_profile: PrivacyProfile::HybridWithLocalFallback,
        candidates: vec![provider_id],
        retry: RetryPolicy {
            max_retries: 0,
            ..RetryPolicy::default()
        },
        durable: false,
        domain: RouteDomain::Llm,
    };
    let engine = TemplateSummarizer::new(Arc::new(
        RoutedLlmClient::new(router, policy).with_generation(Some(0.2), Some(1_024)),
    ));
    let request = SummaryRequest {
        template_id: "executive-minutes".into(),
        metadata: SessionMetadata {
            title: Some("Teste manual T15".into()),
            attendees: vec!["Ana".into(), "Bruno".into()],
            ..SessionMetadata::default()
        },
        started_at: Some(Utc::now()),
        manual_notes_md: Some("decidir prazo da auditoria".into()),
        transcript_text: "Ana: precisamos contratar a auditoria fiscal até sexta.\n\
                          Bruno: combinado, eu envio o plano de contingência amanhã."
            .into(),
        output_language: "pt-BR".into(),
    };
    let out = engine.summarize(&request).await.expect("resumo gerado");
    println!("{}", out.markdown);
    assert!(out.markdown.contains("template_id: executive-minutes"));
}
