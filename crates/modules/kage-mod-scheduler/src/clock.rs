//! Relógio injetável: o código de produção usa [`SystemClock`]; os testes usam [`ManualClock`]
//! para simular suspensão do sistema e passagem de tempo sem dormir.

use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};

/// Fonte de "agora" (UTC).
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

/// Relógio de parede do sistema.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Relógio simulado, avançado manualmente.
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<DateTime<Utc>>,
}

impl ManualClock {
    pub fn new(start: DateTime<Utc>) -> Self {
        Self {
            now: Mutex::new(start),
        }
    }

    pub fn set(&self, instant: DateTime<Utc>) {
        *self.lock() = instant;
    }

    pub fn advance(&self, by: Duration) {
        let mut guard = self.lock();
        *guard += by;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DateTime<Utc>> {
        // Um pânico em outro teste não invalida o valor guardado (um `DateTime` é sempre válido).
        self.now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.lock()
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn relogio_manual_avanca_e_define() {
        let inicio = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let clock = ManualClock::new(inicio);
        assert_eq!(clock.now(), inicio);
        clock.advance(Duration::hours(3));
        assert_eq!(clock.now(), inicio + Duration::hours(3));
        clock.set(inicio);
        assert_eq!(clock.now(), inicio);
    }
}
