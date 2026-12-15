//! `RoutedProvider` + `ResilientRouter`: execução resiliente com Circuit Breaker,
//! retry com backoff/jitter, `Retry-After`, failover e fila durável (RFC 02 §6–§7.1).
//!
//! Integra-se ao [`crate::CircuitBreaker`] existente (sonda única em `HalfOpen`, cooldown por tipo
//! de falha). A privacidade é **estrutural**: `PrivacyProfile::AirGappedLocalOnly` filtra os
//! provedores remotos antes de qualquer execução, então os `execute` deles nunca são chamados.
//!
//! `ProviderFailure::Unavailable` (provedor local ausente ou morto) faz failover imediato e tira o
//! provedor do resto da requisição: as rodadas de retry seguintes não o chamam de novo. Se todos
//! os candidatos ficaram `Unavailable`, o job durável só vence depois do `transient_cooldown`
//! padrão (120 s), em vez de imediatamente.
//!
//! Ao enfileirar, o job recebe `max_attempts = DEFAULT_MAX_ATTEMPTS` e uma `idempotency_key`
//! `exec-{domínio}-{agora_ms}-{id do job}`, única mesmo para duas execuções no mesmo milissegundo.
//! Uma chave derivada da própria requisição (RFC 02 §6.6: `sha256(domain + session_id + chunk)`)
//! fica com o consumidor da fila, que ainda não existe.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::queue::{
    DurableJobQueue, RouteDomain, RouterJob, RouterJobStatus, DEFAULT_MAX_ATTEMPTS,
};
use crate::{CircuitBreaker, CircuitConfig, PrivacyProfile, ProviderFailure};

/// Localidade do provedor: separa remoto (cloud) de local para o filtro de privacidade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderLocality {
    OnDeviceNative,
    OnDeviceLocalModel,
    CloudApi,
}

/// Contrato de um provedor roteável (STT, LLM ou TTS). Req/Res genéricos (RFC 02 §7.1).
#[async_trait]
pub trait RoutedProvider<Req, Res>: Send + Sync
where
    Req: Send + Sync,
    Res: Send + Sync,
{
    fn provider_id(&self) -> &str;
    fn locality(&self) -> ProviderLocality;
    /// `true` quando o provedor é uma API cloud (remota).
    fn is_remote(&self) -> bool {
        self.locality() == ProviderLocality::CloudApi
    }
    fn supports_language(&self, _locale: Option<&str>) -> bool {
        true
    }
    fn supports_streaming(&self) -> bool {
        false
    }
    async fn execute(&self, request: &Req) -> Result<Res, ProviderFailure>;
}

/// Política de retry inline (backoff exponencial com jitter; teto em `cap_backoff_ms`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetryPolicy {
    /// Número de tentativas adicionais após a primeira (0 = uma tentativa).
    pub max_retries: u32,
    pub base_backoff_ms: u64,
    pub cap_backoff_ms: u64,
    /// Teto de espera inline por `Retry-After` (acima disso a espera é tratada pela fila).
    pub max_inline_retry_after_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 2,
            base_backoff_ms: 250,
            cap_backoff_ms: 4_000,
            max_inline_retry_after_ms: 1_500,
        }
    }
}

/// Política de roteamento de uma requisição: privacidade + ordem dos candidatos + retry + durabilidade.
#[derive(Debug, Clone)]
pub struct RoutePolicy {
    pub privacy_profile: PrivacyProfile,
    /// Candidatos na ordem da política (por `provider_id`).
    pub candidates: Vec<String>,
    pub retry: RetryPolicy,
    /// Quando `true` e todos os candidatos falharem, o job é enfileirado na fila durável.
    pub durable: bool,
    pub domain: RouteDomain,
}

/// Erro final de [`ResilientRouter::execute`].
#[derive(Debug, Error)]
pub enum RouterExecutionError {
    #[error("requisição rejeitada sem failover: {0}")]
    NonRetryable(#[from] ProviderFailure),
    #[error("todos os provedores falharam; job enfileirado ({job_id})")]
    AllProvidersExhaustedQueued { job_id: Uuid },
    #[error("todos os provedores falharam e não foi possível enfileirar: {0}")]
    ExhaustedAndQueueFailed(String),
}

/// Coordenador unificado (reutilizado por STT, LLM e TTS).
pub struct ResilientRouter<Req, Res>
where
    Req: Send + Sync,
    Res: Send + Sync,
{
    providers: HashMap<String, Arc<dyn RoutedProvider<Req, Res>>>,
    breakers: Arc<std::sync::RwLock<HashMap<String, CircuitBreaker>>>,
    /// Contador determinístico para jitter (testes injetam um fixo).
    jitter: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Espera entre retries/`Retry-After`; injetável para testes (padrão: `std::thread::sleep`).
    waiter: Arc<dyn Fn(Duration) + Send + Sync>,
    queue: Option<Arc<dyn DurableJobQueue>>,
    /// Relógio em epoch ms para os jobs enfileirados; injetável para testes.
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl<Req, Res> Default for ResilientRouter<Req, Res>
where
    Req: Send + Sync,
    Res: Send + Sync,
{
    fn default() -> Self {
        let seed = Uuid::new_v4().as_u128() as u64;
        let jitter: Arc<dyn Fn() -> u64 + Send + Sync> = {
            let state = std::sync::atomic::AtomicU64::new(seed);
            Arc::new(move || {
                let mut x =
                    state.fetch_add(0x9E3779B97F4A7C15, std::sync::atomic::Ordering::Relaxed);
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                x.wrapping_mul(0x2545F4914F6CDD1D) % 250
            })
        };
        Self::with_deps(
            vec![],
            jitter,
            Arc::new(std::thread::sleep),
            None,
            RouteDomain::Llm,
        )
    }
}

impl<Req, Res> ResilientRouter<Req, Res>
where
    Req: Send + Sync,
    Res: Send + Sync,
{
    /// Constrói um router com os provedores e a fila durável opcional.
    pub fn new(
        providers: Vec<Arc<dyn RoutedProvider<Req, Res>>>,
        queue: Option<Arc<dyn DurableJobQueue>>,
        domain: RouteDomain,
    ) -> Self {
        let jitter: Arc<dyn Fn() -> u64 + Send + Sync> = Arc::new(default_jitter);
        Self::with_deps(
            providers,
            jitter,
            Arc::new(std::thread::sleep),
            queue,
            domain,
        )
    }

    /// Constrói com relógio/jitter/waiter injetáveis (testes determinísticos).
    #[allow(clippy::too_many_arguments)]
    pub fn with_deps(
        providers: Vec<Arc<dyn RoutedProvider<Req, Res>>>,
        jitter: Arc<dyn Fn() -> u64 + Send + Sync>,
        waiter: Arc<dyn Fn(Duration) + Send + Sync>,
        queue: Option<Arc<dyn DurableJobQueue>>,
        _domain: RouteDomain,
    ) -> Self {
        let mut map = HashMap::with_capacity(providers.len());
        let mut breakers = HashMap::with_capacity(providers.len());
        for provider in providers {
            let id = provider.provider_id().to_string();
            breakers.insert(id.clone(), CircuitBreaker::new(CircuitConfig::default()));
            map.insert(id, provider);
        }
        Self {
            providers: map,
            breakers: Arc::new(std::sync::RwLock::new(breakers)),
            jitter,
            waiter,
            queue,
            clock: Arc::new(now_ms),
        }
    }

    /// Troca o relógio (epoch ms) usado em `next_attempt_at_ms` e na chave dos jobs enfileirados.
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    pub fn provider(&self, id: &str) -> Option<&Arc<dyn RoutedProvider<Req, Res>>> {
        self.providers.get(id)
    }

    /// Filtra os candidatos **preservando estruturalmente** `PrivacyProfile::AirGappedLocalOnly`:
    /// provedores remotos são removidos antes da execução (nunca chegam a `execute`).
    pub fn select_candidates(
        &self,
        privacy: PrivacyProfile,
        ordered_ids: &[String],
    ) -> Vec<String> {
        let allow_remote = privacy != PrivacyProfile::AirGappedLocalOnly;
        ordered_ids
            .iter()
            .filter(|id| {
                self.providers
                    .get(id.as_str())
                    .map(|p| allow_remote || !p.is_remote())
                    .unwrap_or(false)
            })
            .cloned()
            .collect()
    }

    /// Primeiro candidato saudável e permitido para streaming, na ordem da política.
    /// Failover no meio de um stream fica fora do escopo (T05).
    pub fn select_streaming(
        &self,
        privacy: PrivacyProfile,
        ordered_ids: &[String],
    ) -> Option<String> {
        ordered_ids
            .iter()
            .find(|id| {
                let Some(p) = self.providers.get(id.as_str()) else {
                    return false;
                };
                let allowed = privacy != PrivacyProfile::AirGappedLocalOnly || !p.is_remote();
                if !allowed || !p.supports_streaming() {
                    return false;
                }
                let open = self
                    .breakers
                    .read()
                    .unwrap()
                    .get(id.as_str())
                    .map(|b| b.state() == crate::CircuitState::Open)
                    .unwrap_or(true);
                !open
            })
            .cloned()
    }

    /// Executa `request` com a política `policy`. Ver doc do módulo.
    pub async fn execute(
        &self,
        request: &Req,
        policy: &RoutePolicy,
    ) -> Result<Res, RouterExecutionError> {
        let candidates = self.select_candidates(policy.privacy_profile, &policy.candidates);
        if candidates.is_empty() {
            return self
                .exhaust(
                    policy,
                    ProviderFailure::Transient(
                        "nenhum candidato elegível (privacidade ou não registrado)".into(),
                    ),
                )
                .await;
        }

        let attempts = policy.retry.max_retries.saturating_add(1).max(1);
        let mut last_error = None;
        // Provedores fora do resto desta requisição (`Unavailable`): sem retry no mesmo provedor.
        let mut excluded: HashSet<&str> = HashSet::new();
        for attempt in 0..attempts {
            for id in &candidates {
                if excluded.contains(id.as_str()) {
                    continue;
                }
                let provider = match self.providers.get(id) {
                    Some(p) => p,
                    None => continue,
                };
                let breaker = self.breakers.read().unwrap().get(id).cloned();
                // Pula circuitos abertos.
                let permit = match &breaker {
                    Some(b) => match b.try_acquire() {
                        Ok(p) => p,
                        Err(_) => continue,
                    },
                    None => continue,
                };
                match provider.execute(request).await {
                    Ok(res) => {
                        permit.success();
                        return Ok(res);
                    }
                    Err(fail) => {
                        permit.failure(&fail);
                        last_error = Some(fail.clone());
                        // Respeita `Retry-After` inline (limitado ao teto). Não conta contra failover.
                        if let ProviderFailure::RateLimited {
                            retry_after: Some(ra),
                            ..
                        } = &fail
                        {
                            let cap = Duration::from_millis(policy.retry.max_inline_retry_after_ms);
                            let wait = ra.min(&cap);
                            (self.waiter)(*wait);
                        }
                        if fail.excludes_provider_for_request() {
                            excluded.insert(id.as_str());
                        }
                        if fail.should_failover() {
                            continue; // próximo candidato
                        }
                        return Err(RouterExecutionError::NonRetryable(fail));
                    }
                }
            }
            // Todos os candidatos saíram da requisição: outra rodada não chamaria ninguém.
            if candidates.iter().all(|id| excluded.contains(id.as_str())) {
                break;
            }
            // Backoff entre tentativas (exponencial + jitter), com espera injetável.
            if attempt + 1 < attempts {
                let backoff = self.backoff_ms(policy.retry.base_backoff_ms, attempt);
                (self.waiter)(Duration::from_millis(backoff));
            }
        }
        let err =
            last_error.unwrap_or_else(|| ProviderFailure::Transient("falha desconhecida".into()));
        // Todos os candidatos `Unavailable` (worker que não sobe, modelo faltando): o job durável
        // só volta depois do cooldown comum, senão o consumidor gastaria as tentativas em segundos.
        let delay = if candidates.iter().all(|id| excluded.contains(id.as_str())) {
            unavailable_requeue_delay_ms()
        } else {
            0
        };
        self.exhaust_after(policy, err, delay).await
    }

    fn backoff_ms(&self, base_ms: u64, attempt: u32) -> u64 {
        let exp = base_ms.saturating_mul(1u64 << attempt.min(63));
        let cap = exp.min(4_000);
        cap + self.jitter_range()
    }

    fn jitter_range(&self) -> u64 {
        (self.jitter)()
    }

    async fn exhaust(
        &self,
        policy: &RoutePolicy,
        err: ProviderFailure,
    ) -> Result<Res, RouterExecutionError> {
        self.exhaust_after(policy, err, 0).await
    }

    /// Esgotou: enfileira (política durável) com `next_attempt_at_ms = agora + delay_ms`.
    async fn exhaust_after(
        &self,
        policy: &RoutePolicy,
        err: ProviderFailure,
        delay_ms: i64,
    ) -> Result<Res, RouterExecutionError> {
        if policy.durable && self.queue.is_some() {
            match self.enqueue(policy, &err, delay_ms).await {
                Ok(job_id) => Err(RouterExecutionError::AllProvidersExhaustedQueued { job_id }),
                Err(e) => Err(RouterExecutionError::ExhaustedAndQueueFailed(e)),
            }
        } else if policy.durable {
            Err(RouterExecutionError::ExhaustedAndQueueFailed(
                "política durável sem fila configurada".into(),
            ))
        } else {
            Err(RouterExecutionError::NonRetryable(err))
        }
    }

    async fn enqueue(
        &self,
        policy: &RoutePolicy,
        err: &ProviderFailure,
        delay_ms: i64,
    ) -> Result<Uuid, String> {
        let queue = self.queue.as_ref().ok_or("fila não configurada")?;
        let id = Uuid::new_v4();
        let now = (self.clock)();
        let job = RouterJob {
            id,
            domain: policy.domain,
            // O id do job (UUID v4) torna a chave única mesmo no mesmo milissegundo.
            idempotency_key: format!("exec-{}-{now}-{id}", domain_tag(policy.domain)),
            privacy_profile: policy.privacy_profile,
            payload_ref_json: "{\"queued\":true}".into(),
            status: RouterJobStatus::Pending,
            attempts: 0,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            next_attempt_at_ms: now.saturating_add(delay_ms),
            lease_until_ms: None,
            last_error: Some(err.to_string()),
        };
        queue.enqueue(job).await.map_err(|e| e.to_string())?;
        Ok(id)
    }
}

fn default_jitter() -> u64 {
    0
}

/// Atraso do job durável quando todos os candidatos estão `Unavailable`: o `transient_cooldown`
/// padrão do circuito (120 s), o mesmo prazo em que o circuito voltaria a testar o provedor.
fn unavailable_requeue_delay_ms() -> i64 {
    i64::try_from(CircuitConfig::default().transient_cooldown.as_millis()).unwrap_or(i64::MAX)
}

/// Rótulo do domínio na `idempotency_key` (o mesmo texto da coluna `router_jobs.domain`).
fn domain_tag(domain: RouteDomain) -> &'static str {
    match domain {
        RouteDomain::Stt => "stt",
        RouteDomain::Llm => "llm",
        RouteDomain::Tts => "tts",
    }
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::InMemoryJobQueue;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Um provedor mock que responde com um resultado fixo e conta cada `execute`.
    struct MockProvider {
        id: String,
        locality: ProviderLocality,
        streaming: bool,
        result: Result<&'static str, ProviderFailure>,
        calls: AtomicUsize,
    }

    impl MockProvider {
        fn new(
            id: &str,
            locality: ProviderLocality,
            streaming: bool,
            result: Result<&'static str, ProviderFailure>,
        ) -> Arc<Self> {
            Arc::new(Self {
                id: id.into(),
                locality,
                streaming,
                result,
                calls: AtomicUsize::new(0),
            })
        }
    }

    #[async_trait]
    impl RoutedProvider<u8, &'static str> for MockProvider {
        fn provider_id(&self) -> &str {
            &self.id
        }
        fn locality(&self) -> ProviderLocality {
            self.locality
        }
        fn supports_streaming(&self) -> bool {
            self.streaming
        }
        async fn execute(&self, _request: &u8) -> Result<&'static str, ProviderFailure> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.result.clone()
        }
    }

    fn calls(p: &MockProvider) -> usize {
        p.calls.load(Ordering::SeqCst)
    }

    fn transient() -> ProviderFailure {
        ProviderFailure::Transient("503".into())
    }

    fn rate_limit(retry_after: Duration) -> ProviderFailure {
        ProviderFailure::RateLimited {
            message: "slow down".into(),
            retry_after: Some(retry_after),
        }
    }

    /// Mounta um router vazio, com jitter 0 e waiter no-op (não espera de verdade).
    fn router<Req, Res>(
        providers: Vec<Arc<dyn RoutedProvider<Req, Res>>>,
        queue: Option<Arc<dyn DurableJobQueue>>,
        domain: RouteDomain,
    ) -> ResilientRouter<Req, Res>
    where
        Req: Send + Sync,
        Res: Send + Sync,
    {
        ResilientRouter::with_deps(providers, Arc::new(|| 0), Arc::new(|_| {}), queue, domain)
    }

    fn policy(candidates: &[&str], durable: bool) -> RoutePolicy {
        RoutePolicy {
            privacy_profile: PrivacyProfile::HybridWithLocalFallback,
            candidates: candidates.iter().map(|s| s.to_string()).collect(),
            retry: RetryPolicy {
                max_retries: 1,
                base_backoff_ms: 0,
                cap_backoff_ms: 0,
                max_inline_retry_after_ms: 100,
            },
            durable,
            domain: RouteDomain::Llm,
        }
    }

    /// Feedbacks a o waiter para capturar as durações de espera pedidas.
    type Waiter = Arc<dyn Fn(Duration) + Send + Sync>;

    #[tokio::test]
    async fn executes_first_healthy_candidate_preferring_policy_order() {
        let a = MockProvider::new("a", ProviderLocality::OnDeviceNative, false, Ok("A"));
        let b = MockProvider::new("b", ProviderLocality::CloudApi, false, Ok("B"));
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        let out = r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
        assert_eq!(out, "A");
        assert_eq!(calls(&a), 1);
        assert_eq!(calls(&b), 0);
    }

    #[tokio::test]
    async fn fails_over_on_5xx_to_next_candidate() {
        let a = MockProvider::new("a", ProviderLocality::CloudApi, false, Err(transient()));
        let b = MockProvider::new("b", ProviderLocality::OnDeviceNative, false, Ok("B"));
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        let out = r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
        assert_eq!(out, "B");
        assert_eq!(calls(&a), 1);
        assert_eq!(calls(&b), 1);
    }

    #[test]
    fn rate_limit_respects_retry_after_via_waiter() {
        // Usamos um waiter que grava a espera mínima pedida.
        let a = MockProvider::new(
            "a",
            ProviderLocality::CloudApi,
            false,
            Err(rate_limit(Duration::from_millis(60))),
        );
        let b = MockProvider::new("b", ProviderLocality::OnDeviceNative, false, Ok("B"));
        let waits = Arc::new(std::sync::Mutex::new(Vec::new()));
        {
            let record: Waiter = Arc::new({
                let w = Arc::clone(&waits);
                move |d| w.lock().unwrap().push(d)
            });
            local_block_on(async {
                let p: Vec<Arc<dyn RoutedProvider<u8, &'static str>>> = vec![a.clone(), b.clone()];
                let r = ResilientRouter::with_deps(
                    p,
                    Arc::new(|| 0),
                    record.clone(),
                    None,
                    RouteDomain::Stt,
                );
                let _ = r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
            });
        }
        let waits = waits.lock().unwrap();
        // O 429 com `Retry-After=60ms` deve ter sido respeitado antes do failover.
        assert!(
            waits.iter().any(|d| *d == Duration::from_millis(60)),
            "Retry-After não foi respeitado: {waits:?}"
        );
    }

    #[tokio::test]
    async fn airgapped_filters_remote_providers_structurally() {
        let remote = MockProvider::new("cloud", ProviderLocality::CloudApi, false, Ok("CLOUD"));
        let local = MockProvider::new(
            "local",
            ProviderLocality::OnDeviceLocalModel,
            false,
            Ok("LOCAL"),
        );
        let r = router(
            vec![
                remote.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                local.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        let mut p = policy(&["cloud", "local"], false);
        p.privacy_profile = PrivacyProfile::AirGappedLocalOnly;
        let out = r.execute(&1, &p).await.unwrap();
        assert_eq!(out, "LOCAL");
        // Estrutural: o provedor remoto NUNCA foi chamado.
        assert_eq!(calls(&remote), 0);
        assert_eq!(calls(&local), 1);
    }

    #[tokio::test]
    async fn when_all_fail_and_durable_enqueues_job() {
        let a = MockProvider::new("a", ProviderLocality::CloudApi, false, Err(transient()));
        let b = MockProvider::new(
            "b",
            ProviderLocality::OnDeviceNative,
            false,
            Err(transient()),
        );
        let queue = Arc::new(InMemoryJobQueue::new());
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            Some(queue.clone() as Arc<dyn DurableJobQueue>),
            RouteDomain::Llm,
        );
        let res = r.execute(&1, &policy(&["a", "b"], true)).await;
        match res {
            Err(RouterExecutionError::AllProvidersExhaustedQueued { .. }) => {}
            other => panic!("esperado enfileirar, obtido {other:?}"),
        }
        assert_eq!(queue.len(), 1);
    }

    #[tokio::test]
    async fn non_durable_exhaustion_returns_first_error() {
        let a = MockProvider::new(
            "a",
            ProviderLocality::OnDeviceNative,
            false,
            Err(transient()),
        );
        let r = router(
            vec![a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>],
            None,
            RouteDomain::Stt,
        );
        let res = r.execute(&1, &policy(&["a"], false)).await;
        assert!(matches!(res, Err(RouterExecutionError::NonRetryable(_))));
    }

    #[tokio::test]
    async fn invalid_request_does_not_failover() {
        let a = MockProvider::new(
            "a",
            ProviderLocality::CloudApi,
            false,
            Err(ProviderFailure::InvalidRequest("400".into())),
        );
        let b = MockProvider::new("b", ProviderLocality::OnDeviceNative, false, Ok("B"));
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        let res = r.execute(&1, &policy(&["a", "b"], false)).await;
        assert!(matches!(
            res,
            Err(RouterExecutionError::NonRetryable(
                ProviderFailure::InvalidRequest(_)
            ))
        ));
        assert_eq!(calls(&b), 0, "InvalidRequest não deve acionar failover");
    }

    #[tokio::test]
    async fn select_streaming_returns_first_healthy_and_allowed() {
        let local = MockProvider::new("local", ProviderLocality::OnDeviceNative, true, Ok("L"));
        let cloud = MockProvider::new("cloud", ProviderLocality::CloudApi, true, Ok("C"));
        let r = router(
            vec![
                cloud.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                local.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        // AirGapped: devolve o local, nunca o cloud.
        let picked = r.select_streaming(
            PrivacyProfile::AirGappedLocalOnly,
            &["cloud".into(), "local".into()],
        );
        assert_eq!(picked.unwrap(), "local");
        // Hybrid: devolve o primeiro da ordem (cloud).
        let picked = r.select_streaming(
            PrivacyProfile::HybridWithLocalFallback,
            &["cloud".into(), "local".into()],
        );
        assert_eq!(picked.unwrap(), "cloud");
    }

    #[tokio::test]
    async fn skips_open_circuit_and_fails_over() {
        let a = MockProvider::new("a", ProviderLocality::CloudApi, false, Err(transient()));
        let b = MockProvider::new("b", ProviderLocality::OnDeviceNative, false, Ok("B"));
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        // Abre o circuito de "a": 3 falhas consecutivas (threshold).
        for _ in 0..5 {
            let _ = r.execute(&1, &policy(&["a"], false)).await;
        }
        // Agora "a" está aberto: execute deve pular a e ir para b.
        let out = r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
        assert_eq!(out, "B");
        assert_eq!(calls(&b), 1);
    }

    fn unavailable() -> ProviderFailure {
        ProviderFailure::Unavailable("worker não sobe".into())
    }

    fn breaker_state<Req: Send + Sync, Res: Send + Sync>(
        r: &ResilientRouter<Req, Res>,
        id: &str,
    ) -> crate::CircuitState {
        r.breakers.read().unwrap().get(id).unwrap().state()
    }

    #[tokio::test]
    async fn unavailable_fails_over_immediately_without_retrying_same_provider() {
        // Com retry (max_retries = 1): o `Transient` é tentado de novo, o `Unavailable` não.
        let a = MockProvider::new(
            "a",
            ProviderLocality::OnDeviceLocalModel,
            false,
            Err(unavailable()),
        );
        let b = MockProvider::new("b", ProviderLocality::CloudApi, false, Err(transient()));
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        let res = r.execute(&1, &policy(&["a", "b"], false)).await;
        assert!(matches!(res, Err(RouterExecutionError::NonRetryable(_))));
        assert_eq!(calls(&a), 1, "Unavailable: nenhum retry no mesmo provedor");
        assert_eq!(calls(&b), 2, "Transient continua com retry");

        // E o failover entrega o resultado do próximo candidato.
        let a = MockProvider::new(
            "a",
            ProviderLocality::OnDeviceLocalModel,
            false,
            Err(unavailable()),
        );
        let b = MockProvider::new("b", ProviderLocality::OnDeviceNative, false, Ok("B"));
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        let out = r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
        assert_eq!(out, "B");
        assert_eq!(calls(&a), 1);
        assert_eq!(calls(&b), 1);
    }

    #[tokio::test]
    async fn unavailable_does_not_block_provider_like_auth() {
        // Unavailable: o circuito continua fechado e a próxima requisição tenta o provedor de novo.
        let a = MockProvider::new(
            "a",
            ProviderLocality::OnDeviceLocalModel,
            false,
            Err(unavailable()),
        );
        let b = MockProvider::new("b", ProviderLocality::OnDeviceNative, false, Ok("B"));
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
        assert_eq!(breaker_state(&r, "a"), crate::CircuitState::Closed);
        r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
        assert_eq!(calls(&a), 2, "sem bloqueio longo: a volta a ser tentado");

        // Auth (para comparar): o circuito abre na hora e a segunda requisição pula o provedor.
        let a = MockProvider::new(
            "a",
            ProviderLocality::CloudApi,
            false,
            Err(ProviderFailure::Auth("401".into())),
        );
        let b = MockProvider::new("b", ProviderLocality::OnDeviceNative, false, Ok("B"));
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            None,
            RouteDomain::Stt,
        );
        r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
        assert_eq!(breaker_state(&r, "a"), crate::CircuitState::Open);
        r.execute(&1, &policy(&["a", "b"], false)).await.unwrap();
        assert_eq!(calls(&a), 1);
    }

    #[tokio::test]
    async fn only_unavailable_candidates_skip_backoff_and_enqueue() {
        let a = MockProvider::new(
            "a",
            ProviderLocality::OnDeviceLocalModel,
            false,
            Err(unavailable()),
        );
        let waits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record: Waiter = Arc::new({
            let w = Arc::clone(&waits);
            move |d| w.lock().unwrap().push(d)
        });
        let queue = Arc::new(InMemoryJobQueue::new());
        let r = ResilientRouter::with_deps(
            vec![a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>],
            Arc::new(|| 0),
            record,
            Some(queue.clone() as Arc<dyn DurableJobQueue>),
            RouteDomain::Stt,
        )
        .with_clock(Arc::new(|| 1_000));
        let mut p = policy(&["a"], true);
        p.retry.max_retries = 3;
        p.retry.base_backoff_ms = 100;
        let res = r.execute(&1, &p).await;
        let Err(RouterExecutionError::AllProvidersExhaustedQueued { job_id }) = res else {
            panic!("esperado enfileirar, obtido {res:?}");
        };
        assert_eq!(calls(&a), 1);
        assert!(
            waits.lock().unwrap().is_empty(),
            "sem candidatos restantes, não há backoff"
        );
        assert_eq!(queue.len(), 1);
        let job = queue.get(job_id).unwrap();
        assert_eq!(
            job.next_attempt_at_ms,
            1_000 + 120_000,
            "todos Unavailable: o job só vence depois do cooldown comum"
        );
        let erro = job.last_error.unwrap();
        assert!(
            erro.contains("indisponível") && erro.contains("worker não sobe"),
            "{erro}"
        );

        // Se algum candidato falhou com outra coisa, o job vence na hora (comportamento antigo).
        let b = MockProvider::new("b", ProviderLocality::CloudApi, false, Err(transient()));
        let queue = Arc::new(InMemoryJobQueue::new());
        let r = router(
            vec![
                a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>,
                b.clone(),
            ],
            Some(queue.clone() as Arc<dyn DurableJobQueue>),
            RouteDomain::Stt,
        )
        .with_clock(Arc::new(|| 1_000));
        let Err(RouterExecutionError::AllProvidersExhaustedQueued { job_id }) =
            r.execute(&1, &policy(&["a", "b"], true)).await
        else {
            panic!("esperado enfileirar");
        };
        assert_eq!(queue.get(job_id).unwrap().next_attempt_at_ms, 1_000);
    }

    #[tokio::test]
    async fn idempotency_keys_do_not_collide_in_the_same_millisecond() {
        let a = MockProvider::new("a", ProviderLocality::CloudApi, false, Err(transient()));
        let queue = Arc::new(InMemoryJobQueue::new());
        let r = router(
            vec![a.clone() as Arc<dyn RoutedProvider<u8, &'static str>>],
            Some(queue.clone() as Arc<dyn DurableJobQueue>),
            RouteDomain::Llm,
        )
        .with_clock(Arc::new(|| 1_234));

        let mut ids = Vec::new();
        for _ in 0..2 {
            match r.execute(&1, &policy(&["a"], true)).await {
                Err(RouterExecutionError::AllProvidersExhaustedQueued { job_id }) => {
                    ids.push(job_id)
                }
                other => panic!("esperado enfileirar, obtido {other:?}"),
            }
        }
        assert_eq!(queue.len(), 2, "o segundo enqueue não pode virar no-op");
        let first = queue.get(ids[0]).unwrap();
        let second = queue.get(ids[1]).unwrap();
        assert_ne!(first.idempotency_key, second.idempotency_key);
        for job in [&first, &second] {
            assert!(
                job.idempotency_key.starts_with("exec-llm-1234-"),
                "{}",
                job.idempotency_key
            );
            assert_eq!(job.next_attempt_at_ms, 1_234);
            assert_eq!(job.max_attempts, DEFAULT_MAX_ATTEMPTS);
        }
    }

    fn local_block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }
}
