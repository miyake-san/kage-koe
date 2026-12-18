//! Model Router resiliente com Circuit Breaker e Failover determinístico.
//!
//! Reutilizável tanto por `kage-core-stt` (transcrição) quanto por
//! `kage-mod-summarizer` (LLMs) e `kage-mod-voice-studio` (TTS).
//!
//! O [`CircuitBreaker`] corrige os achados P0 da auditoria da RFC 02:
//! - **Sonda única em `HalfOpen`, com RAII:** só um chamador testa o provedor após o cooldown; se a
//!   future dele for cancelada (timeout, `tokio::select!`, `StopSession`), o `Drop` do [`Permit`]
//!   libera a sonda, e o circuito nunca fica preso em `HalfOpen`.
//! - **Cooldown por tipo de falha:** `429` respeita `Retry-After`; credencial (`401/403`) e cota
//!   (`402`) abrem o circuito na hora, com cooldowns próprios (600 s e 1800 s). Provedor local
//!   indisponível (`Unavailable`: worker que não sobe, modelo faltando) conta como falha comum,
//!   igual a `Transient`.

pub mod queue;
pub mod resilient;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use queue::{
    DurableJobQueue, InMemoryJobQueue, JobLease, QueueError, RouteDomain, RouterJob,
    RouterJobStatus, DEFAULT_MAX_ATTEMPTS,
};
pub use resilient::{
    ProviderLocality, ResilientRouter, RetryPolicy, RoutePolicy, RoutedProvider,
    RouterExecutionError,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrivacyProfile {
    /// Apenas provedores 100% locais/on-device (nunca faz chamadas externas).
    AirGappedLocalOnly,
    /// Permite APIs cloud com fallback local garantido.
    HybridWithLocalFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Debug, Clone, Error)]
pub enum ProviderFailure {
    #[error("rate limit (429): {message}")]
    RateLimited {
        message: String,
        /// Valor do cabeçalho `Retry-After`, quando o provedor informa.
        retry_after: Option<Duration>,
    },
    #[error("credencial inválida (401/403): {0}")]
    Auth(String),
    #[error("cota/pagamento esgotado (402): {0}")]
    Quota(String),
    #[error("indisponibilidade temporária (5xx/timeout/rede): {0}")]
    Transient(String),
    #[error("requisição inválida (400): {0}")]
    InvalidRequest(String),
    /// Provedor **local** ausente ou morto: worker que não sobe, binário inexistente, modelo
    /// faltando ou que não carrega. Repetir no mesmo provedor durante a mesma requisição não
    /// adianta, então o router faz failover imediato e não volta a ele nas rodadas seguintes.
    /// No circuit breaker conta como falha comum (igual a `Transient`: abre depois de
    /// `failure_threshold` falhas seguidas, com `transient_cooldown`), sem o bloqueio longo de
    /// `Auth`, porque alguém pode baixar o modelo a qualquer momento.
    #[error("provedor local indisponível: {0}")]
    Unavailable(String),
}

impl ProviderFailure {
    /// Define se o erro deve acionar failover imediato para o próximo provedor da cadeia.
    /// Uma requisição inválida falharia igual em qualquer provedor.
    pub fn should_failover(&self) -> bool {
        !matches!(self, Self::InvalidRequest(_))
    }

    /// `true` quando o provedor que falhou deve ser excluído do resto da requisição (sem retry
    /// nele nas rodadas seguintes do `ResilientRouter`). Hoje só `Unavailable`; `Auth`, `Quota` e
    /// `RateLimited` já são pulados pelo circuito, que abre na hora.
    pub fn excludes_provider_for_request(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }

    /// Classifica uma resposta HTTP de erro.
    pub fn from_http_status(
        status: u16,
        retry_after: Option<Duration>,
        message: impl Into<String>,
    ) -> Self {
        let message = message.into();
        match status {
            429 => Self::RateLimited {
                message,
                retry_after,
            },
            401 | 403 => Self::Auth(message),
            402 => Self::Quota(message),
            408 | 500..=599 => Self::Transient(message),
            _ => Self::InvalidRequest(message),
        }
    }
}

/// Interpreta `Retry-After` em segundos (`"120"`). A forma HTTP-date não é suportada e cai no
/// cooldown padrão de rate limit.
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    value.trim().parse::<u64>().ok().map(Duration::from_secs)
}

/// Parâmetros do circuito (valores padrão da RFC 02 §6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitConfig {
    /// Falhas transitórias consecutivas que abrem o circuito.
    pub failure_threshold: u32,
    pub transient_cooldown: Duration,
    /// Usado em `429` sem `Retry-After`.
    pub rate_limit_cooldown: Duration,
    pub auth_cooldown: Duration,
    pub quota_cooldown: Duration,
    /// Teto para um `Retry-After` exagerado.
    pub max_retry_after: Duration,
}

impl Default for CircuitConfig {
    fn default() -> Self {
        Self {
            failure_threshold: 3,
            transient_cooldown: Duration::from_secs(120),
            rate_limit_cooldown: Duration::from_secs(60),
            auth_cooldown: Duration::from_secs(600),
            quota_cooldown: Duration::from_secs(1800),
            max_retry_after: Duration::from_secs(3600),
        }
    }
}

/// Recusa de [`CircuitBreaker::try_acquire`]: o provedor deve ser pulado (failover).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("circuito aberto; tentar de novo em {retry_in:?}")]
pub struct CircuitOpen {
    /// Tempo até o próximo teste possível (zero quando outra sonda já está em andamento).
    pub retry_in: Duration,
}

type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

#[derive(Debug, Clone, Copy)]
enum Inner {
    Closed { consecutive_failures: u32 },
    Open { until: Instant },
    HalfOpen { probe_in_flight: bool },
}

/// Circuit Breaker por provedor, compartilhável entre tasks (`Clone` barato).
#[derive(Clone)]
pub struct CircuitBreaker {
    config: CircuitConfig,
    inner: Arc<Mutex<Inner>>,
    clock: Clock,
}

impl std::fmt::Debug for CircuitBreaker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CircuitBreaker")
            .field("state", &self.state())
            .field("config", &self.config)
            .finish()
    }
}

impl CircuitBreaker {
    pub fn new(config: CircuitConfig) -> Self {
        Self::with_clock(config, Arc::new(Instant::now))
    }

    /// Relógio injetável (testes determinísticos).
    pub fn with_clock(config: CircuitConfig, clock: Clock) -> Self {
        let config = CircuitConfig {
            failure_threshold: config.failure_threshold.max(1),
            ..config
        };
        Self {
            config,
            inner: Arc::new(Mutex::new(Inner::Closed {
                consecutive_failures: 0,
            })),
            clock,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // Um pânico com o lock nunca deixa o estado inconsistente (só atribuições simples).
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn state(&self) -> CircuitState {
        match *self.lock() {
            Inner::Closed { .. } => CircuitState::Closed,
            Inner::Open { until } if (self.clock)() >= until => CircuitState::HalfOpen,
            Inner::Open { .. } => CircuitState::Open,
            Inner::HalfOpen { .. } => CircuitState::HalfOpen,
        }
    }

    /// Pede permissão para chamar o provedor. Em `HalfOpen`, só um chamador recebe a sonda.
    pub fn try_acquire(&self) -> Result<Permit, CircuitOpen> {
        let now = (self.clock)();
        let mut inner = self.lock();
        let is_probe = match *inner {
            Inner::Closed { .. } => false,
            Inner::Open { until } if now < until => {
                return Err(CircuitOpen {
                    retry_in: until - now,
                })
            }
            Inner::Open { .. }
            | Inner::HalfOpen {
                probe_in_flight: false,
            } => {
                *inner = Inner::HalfOpen {
                    probe_in_flight: true,
                };
                true
            }
            Inner::HalfOpen {
                probe_in_flight: true,
            } => {
                return Err(CircuitOpen {
                    retry_in: Duration::ZERO,
                })
            }
        };
        Ok(Permit {
            breaker: self.clone(),
            is_probe,
            settled: false,
        })
    }

    fn open_for(&self, inner: &mut Inner, cooldown: Duration) {
        *inner = Inner::Open {
            until: (self.clock)() + cooldown,
        };
    }

    fn on_success(&self) {
        *self.lock() = Inner::Closed {
            consecutive_failures: 0,
        };
    }

    fn on_failure(&self, is_probe: bool, failure: &ProviderFailure) {
        let cfg = self.config;
        let mut inner = self.lock();
        match failure {
            // Problema da requisição, não do provedor: não conta contra a saúde dele.
            ProviderFailure::InvalidRequest(_) => {
                if is_probe {
                    *inner = Inner::HalfOpen {
                        probe_in_flight: false,
                    };
                }
            }
            ProviderFailure::Auth(_) => self.open_for(&mut inner, cfg.auth_cooldown),
            ProviderFailure::Quota(_) => self.open_for(&mut inner, cfg.quota_cooldown),
            ProviderFailure::RateLimited { retry_after, .. } => {
                let wait = retry_after
                    .unwrap_or(cfg.rate_limit_cooldown)
                    .min(cfg.max_retry_after);
                self.open_for(&mut inner, wait);
            }
            // `Unavailable` é falha comum: conta para o limiar, sem o cooldown longo de `Auth`.
            ProviderFailure::Transient(_) | ProviderFailure::Unavailable(_) => match *inner {
                Inner::Closed {
                    consecutive_failures,
                } => {
                    let failures = consecutive_failures + 1;
                    if failures >= cfg.failure_threshold {
                        self.open_for(&mut inner, cfg.transient_cooldown);
                    } else {
                        *inner = Inner::Closed {
                            consecutive_failures: failures,
                        };
                    }
                }
                // Sonda falhou (ou uma chamada antiga terminou depois): volta a esperar o cooldown.
                _ => self.open_for(&mut inner, cfg.transient_cooldown),
            },
        }
    }

    fn on_abandoned_probe(&self) {
        let mut inner = self.lock();
        if matches!(
            *inner,
            Inner::HalfOpen {
                probe_in_flight: true
            }
        ) {
            *inner = Inner::HalfOpen {
                probe_in_flight: false,
            };
        }
    }
}

/// Autorização para uma chamada. Reporte o resultado com [`Permit::success`] ou
/// [`Permit::failure`]; se ele for descartado sem resultado (future cancelada), a sonda é liberada.
#[must_use = "reporte success()/failure(); descartar libera a sonda sem registrar o resultado"]
pub struct Permit {
    breaker: CircuitBreaker,
    is_probe: bool,
    settled: bool,
}

impl Permit {
    /// `true` quando esta chamada é a sonda única do estado `HalfOpen`.
    pub fn is_probe(&self) -> bool {
        self.is_probe
    }

    pub fn success(mut self) {
        self.settled = true;
        self.breaker.on_success();
    }

    pub fn failure(mut self, failure: &ProviderFailure) {
        self.settled = true;
        self.breaker.on_failure(self.is_probe, failure);
    }
}

impl std::fmt::Debug for Permit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Permit")
            .field("is_probe", &self.is_probe)
            .finish()
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if !self.settled && self.is_probe {
            self.breaker.on_abandoned_probe();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Relógio manual: `advance(ms)` avança o tempo do circuito.
    struct ManualClock {
        offset_ms: Arc<AtomicU64>,
    }

    impl ManualClock {
        fn new() -> (Self, Clock) {
            let base = Instant::now();
            let offset_ms = Arc::new(AtomicU64::new(0));
            let reader = Arc::clone(&offset_ms);
            let clock: Clock =
                Arc::new(move || base + Duration::from_millis(reader.load(Ordering::SeqCst)));
            (Self { offset_ms }, clock)
        }

        fn advance(&self, d: Duration) {
            self.offset_ms
                .fetch_add(d.as_millis() as u64, Ordering::SeqCst);
        }
    }

    fn breaker() -> (CircuitBreaker, ManualClock) {
        let (manual, clock) = ManualClock::new();
        let cfg = CircuitConfig {
            failure_threshold: 2,
            ..CircuitConfig::default()
        };
        (CircuitBreaker::with_clock(cfg, clock), manual)
    }

    fn transient() -> ProviderFailure {
        ProviderFailure::Transient("503".into())
    }

    #[test]
    fn opens_after_threshold_and_closes_on_success() {
        let (cb, clock) = breaker();
        cb.try_acquire().unwrap().failure(&transient());
        assert_eq!(cb.state(), CircuitState::Closed);
        cb.try_acquire().unwrap().failure(&transient());
        assert_eq!(cb.state(), CircuitState::Open);
        assert!(cb.try_acquire().is_err());

        clock.advance(Duration::from_secs(120));
        let probe = cb.try_acquire().unwrap();
        assert!(probe.is_probe());
        probe.success();
        assert_eq!(cb.state(), CircuitState::Closed);
    }

    #[test]
    fn half_open_admits_exactly_one_probe() {
        let (cb, clock) = breaker();
        cb.try_acquire().unwrap().failure(&transient());
        cb.try_acquire().unwrap().failure(&transient());
        clock.advance(Duration::from_secs(121));

        let probe = cb.try_acquire().unwrap();
        assert_eq!(
            cb.try_acquire().unwrap_err().retry_in,
            Duration::ZERO,
            "segunda sonda recusada"
        );
        probe.failure(&transient());
        assert_eq!(
            cb.state(),
            CircuitState::Open,
            "sonda falhou: volta ao cooldown"
        );
    }

    #[test]
    fn cancelled_probe_is_released_by_drop() {
        let (cb, clock) = breaker();
        cb.try_acquire().unwrap().failure(&transient());
        cb.try_acquire().unwrap().failure(&transient());
        clock.advance(Duration::from_secs(121));

        drop(cb.try_acquire().unwrap()); // future cancelada (timeout / select! / StopSession)
        assert!(
            cb.try_acquire().unwrap().is_probe(),
            "nova sonda disponível; nunca fica presa"
        );
    }

    #[test]
    fn rate_limit_honors_retry_after_with_cap() {
        let (cb, clock) = breaker();
        cb.try_acquire()
            .unwrap()
            .failure(&ProviderFailure::RateLimited {
                message: "slow down".into(),
                retry_after: Some(Duration::from_secs(30)),
            });
        assert_eq!(
            cb.try_acquire().unwrap_err().retry_in,
            Duration::from_secs(30)
        );
        clock.advance(Duration::from_secs(30));
        assert!(cb.try_acquire().unwrap().is_probe());

        let (cb, _) = breaker();
        cb.try_acquire()
            .unwrap()
            .failure(&ProviderFailure::RateLimited {
                message: "x".into(),
                retry_after: Some(Duration::from_secs(86_400)),
            });
        assert_eq!(
            cb.try_acquire().unwrap_err().retry_in,
            Duration::from_secs(3600)
        );
    }

    #[test]
    fn auth_and_quota_open_immediately_with_their_own_cooldowns() {
        let (cb, _) = breaker();
        cb.try_acquire()
            .unwrap()
            .failure(&ProviderFailure::Auth("401".into()));
        assert_eq!(
            cb.try_acquire().unwrap_err().retry_in,
            Duration::from_secs(600)
        );

        let (cb, _) = breaker();
        cb.try_acquire()
            .unwrap()
            .failure(&ProviderFailure::Quota("402".into()));
        assert_eq!(
            cb.try_acquire().unwrap_err().retry_in,
            Duration::from_secs(1800)
        );
    }

    #[test]
    fn unavailable_counts_as_common_failure_without_long_cooldown() {
        let (cb, clock) = breaker(); // failure_threshold = 2
        let unavailable = ProviderFailure::Unavailable("modelo ausente".into());
        assert!(unavailable.should_failover());
        assert!(unavailable.excludes_provider_for_request());

        // Uma falha: não abre na hora (Auth abriria por 600 s).
        cb.try_acquire().unwrap().failure(&unavailable);
        assert_eq!(cb.state(), CircuitState::Closed);

        // Segunda falha seguida: abre com o cooldown comum (120 s), não o de Auth.
        cb.try_acquire().unwrap().failure(&unavailable);
        assert_eq!(cb.state(), CircuitState::Open);
        assert_eq!(
            cb.try_acquire().unwrap_err().retry_in,
            Duration::from_secs(120)
        );
        clock.advance(Duration::from_secs(120));
        assert!(cb.try_acquire().unwrap().is_probe());

        // Unavailable e Transient somam no mesmo contador.
        let (cb, _) = breaker();
        cb.try_acquire().unwrap().failure(&transient());
        cb.try_acquire().unwrap().failure(&unavailable);
        assert_eq!(cb.state(), CircuitState::Open);

        // Só Unavailable exclui o provedor do resto da requisição.
        assert!(!transient().excludes_provider_for_request());
        assert!(!ProviderFailure::Auth("401".into()).excludes_provider_for_request());
    }

    #[test]
    fn invalid_requests_do_not_hurt_provider_health() {
        let (cb, _) = breaker();
        for _ in 0..10 {
            cb.try_acquire()
                .unwrap()
                .failure(&ProviderFailure::InvalidRequest("400".into()));
        }
        assert_eq!(cb.state(), CircuitState::Closed);
        assert!(!ProviderFailure::InvalidRequest("x".into()).should_failover());
    }

    #[test]
    fn success_resets_the_transient_counter() {
        let (cb, _) = breaker();
        cb.try_acquire().unwrap().failure(&transient());
        cb.try_acquire().unwrap().success();
        cb.try_acquire().unwrap().failure(&transient());
        assert_eq!(
            cb.state(),
            CircuitState::Closed,
            "falhas não consecutivas não abrem o circuito"
        );
    }

    #[test]
    fn http_status_classification_and_retry_after_parsing() {
        let ra = parse_retry_after(" 42 ");
        assert_eq!(ra, Some(Duration::from_secs(42)));
        assert_eq!(parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), None);
        assert!(matches!(
            ProviderFailure::from_http_status(429, ra, "x"),
            ProviderFailure::RateLimited {
                retry_after: Some(_),
                ..
            }
        ));
        assert!(matches!(
            ProviderFailure::from_http_status(401, None, "x"),
            ProviderFailure::Auth(_)
        ));
        assert!(matches!(
            ProviderFailure::from_http_status(402, None, "x"),
            ProviderFailure::Quota(_)
        ));
        assert!(matches!(
            ProviderFailure::from_http_status(503, None, "x"),
            ProviderFailure::Transient(_)
        ));
        assert!(matches!(
            ProviderFailure::from_http_status(408, None, "x"),
            ProviderFailure::Transient(_)
        ));
        assert!(matches!(
            ProviderFailure::from_http_status(422, None, "x"),
            ProviderFailure::InvalidRequest(_)
        ));
    }

    #[test]
    fn breaker_is_shared_across_threads() {
        let (cb, clock) = breaker();
        cb.try_acquire().unwrap().failure(&transient());
        cb.try_acquire().unwrap().failure(&transient());
        clock.advance(Duration::from_secs(121));

        let probes: usize = (0..8)
            .map(|_| {
                let cb = cb.clone();
                std::thread::spawn(move || cb.try_acquire().map(std::mem::forget).is_ok())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| usize::from(h.join().unwrap()))
            .sum();
        assert_eq!(probes, 1, "só uma thread recebe a sonda");
    }
}
