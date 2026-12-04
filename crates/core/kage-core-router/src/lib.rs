//! Model Router resiliente com Circuit Breaker e Failover determinístico.
//!
//! Reutilizável tanto por `kage-core-stt` (transcrição) quanto por
//! `kage-mod-summarizer` (LLMs) e `kage-mod-voice-studio` (TTS).

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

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

#[derive(Debug, Error)]
pub enum ProviderFailure {
    #[error("rate limit (429): {0}")]
    RateLimited(String),
    #[error("credencial/quota inválida (401/402/403): {0}")]
    AuthOrQuota(String),
    #[error("indisponibilidade temporária (5xx/timeout/rede): {0}")]
    Transient(String),
    #[error("requisição inválida (400): {0}")]
    InvalidRequest(String),
}

impl ProviderFailure {
    /// Define se o erro deve acionar failover imediato para o próximo provedor da cadeia.
    pub fn should_failover(&self) -> bool {
        !matches!(self, Self::InvalidRequest(_))
    }
}

/// Circuit Breaker simples por provedor para evitar latência acumulada em falhas contínuas.
#[derive(Debug, Clone)]
pub struct CircuitBreaker {
    failure_threshold: u32,
    cooldown: Duration,
    consecutive_failures: u32,
    opened_at: Option<Instant>,
}

impl CircuitBreaker {
    pub fn new(failure_threshold: u32, cooldown: Duration) -> Self {
        Self {
            failure_threshold: failure_threshold.max(1),
            cooldown,
            consecutive_failures: 0,
            opened_at: None,
        }
    }

    pub fn state(&self) -> CircuitState {
        match self.opened_at {
            None => CircuitState::Closed,
            Some(since) if since.elapsed() >= self.cooldown => CircuitState::HalfOpen,
            Some(_) => CircuitState::Open,
        }
    }

    pub fn allow_request(&self) -> bool {
        !matches!(self.state(), CircuitState::Open)
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.opened_at = None;
    }

    pub fn record_failure(&mut self) {
        self.consecutive_failures += 1;
        if self.consecutive_failures >= self.failure_threshold {
            self.opened_at = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_circuit_after_threshold_and_closes_on_success() {
        let mut cb = CircuitBreaker::new(2, Duration::from_secs(60));
        assert_eq!(cb.state(), CircuitState::Closed);
        assert!(cb.allow_request());

        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Closed);

        cb.record_failure();
        assert_eq!(cb.state(), CircuitState::Open);
        assert!(!cb.allow_request());

        cb.record_success();
        assert_eq!(cb.state(), CircuitState::Closed);
        assert!(cb.allow_request());
    }
}
