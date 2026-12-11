//! Cálculo de execuções cron no fuso do usuário (`croner` + `chrono-tz`).
//!
//! O cron é avaliado no **relógio de parede local** (`America/Sao_Paulo`, `America/New_York`…) e o
//! resultado volta em UTC. Assim, "todo dia às 12:00" continua sendo meio-dia local mesmo quando o
//! horário de verão desloca o offset (o instante UTC muda, a hora local não).

use std::str::FromStr;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use croner::Cron;

use crate::error::SchedulerError;

/// Expressão cron já validada, presa a um fuso IANA.
#[derive(Debug, Clone)]
pub struct CronSchedule {
    expr: String,
    tz: Tz,
    cron: Cron,
}

impl CronSchedule {
    /// Valida `expr` (5 campos `min hora dia mês dia-da-semana`, ou aliases como `@daily`) e o
    /// nome do fuso IANA.
    pub fn new(expr: &str, timezone: &str) -> Result<Self, SchedulerError> {
        let tz = Tz::from_str(timezone)
            .map_err(|_| SchedulerError::InvalidTimezone(timezone.to_owned()))?;
        let cron = Cron::from_str(expr)
            .map_err(|e| SchedulerError::InvalidCron(format!("`{expr}`: {e}")))?;
        Ok(Self {
            expr: expr.to_owned(),
            tz,
            cron,
        })
    }

    pub fn expression(&self) -> &str {
        &self.expr
    }

    pub fn timezone(&self) -> Tz {
        self.tz
    }

    /// Primeira execução **estritamente depois** de `after`.
    pub fn next_after(&self, after: DateTime<Utc>) -> Result<DateTime<Utc>, SchedulerError> {
        let local = after.with_timezone(&self.tz);
        self.cron
            .find_next_occurrence(&local, false)
            .map(|next| next.with_timezone(&Utc))
            .map_err(|e| SchedulerError::NoNextOccurrence(format!("`{}`: {e}", self.expr)))
    }

    /// Última execução menor ou igual a `at` (`None` se a expressão nunca ocorreu antes).
    pub fn latest_at_or_before(&self, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let local = at.with_timezone(&self.tz);
        self.cron
            .find_previous_occurrence(&local, true)
            .ok()
            .map(|previous| previous.with_timezone(&Utc))
    }

    /// Execuções no intervalo fechado `[from, to]`, em ordem, limitadas a `limit` itens.
    ///
    /// O limite protege contra expressões muito frequentes depois de uma suspensão longa
    /// (`* * * * *` por semanas): o chamador só precisa saber "quantas" até um teto.
    pub fn occurrences_between(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<DateTime<Utc>>, SchedulerError> {
        let mut found = Vec::new();
        if from > to || limit == 0 {
            return Ok(found);
        }
        let local_from = from.with_timezone(&self.tz);
        let mut cursor = match self.cron.find_next_occurrence(&local_from, true) {
            Ok(first) => first.with_timezone(&Utc),
            Err(e) => {
                return Err(SchedulerError::NoNextOccurrence(format!(
                    "`{}`: {e}",
                    self.expr
                )))
            }
        };
        while cursor <= to && found.len() < limit {
            found.push(cursor);
            cursor = self.next_after(cursor)?;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;

    fn utc(y: i32, m: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap()
    }

    #[test]
    fn rejeita_expressao_invalida_e_fuso_desconhecido() {
        assert!(matches!(
            CronSchedule::new("isto não é cron", "UTC"),
            Err(SchedulerError::InvalidCron(_))
        ));
        assert!(matches!(
            CronSchedule::new("0 12 * * *", "Mars/Olympus"),
            Err(SchedulerError::InvalidTimezone(_))
        ));
    }

    #[test]
    fn aceita_alias_daily() {
        let s = CronSchedule::new("@daily", "UTC").unwrap();
        assert_eq!(
            s.next_after(utc(2026, 5, 1, 10, 0)).unwrap(),
            utc(2026, 5, 2, 0, 0)
        );
    }

    #[test]
    fn proxima_execucao_e_estritamente_posterior() {
        let s = CronSchedule::new("0 9 * * *", "UTC").unwrap();
        let exato = utc(2026, 5, 1, 9, 0);
        assert_eq!(s.next_after(exato).unwrap(), utc(2026, 5, 2, 9, 0));
    }

    #[test]
    fn fuso_sao_paulo_converte_para_utc() {
        // São Paulo é UTC-3 o ano todo (sem horário de verão desde 2019).
        let s = CronSchedule::new("0 9 * * *", "America/Sao_Paulo").unwrap();
        assert_eq!(
            s.next_after(utc(2026, 7, 1, 0, 0)).unwrap(),
            utc(2026, 7, 1, 12, 0)
        );
    }

    #[test]
    fn dst_primavera_new_york_mantem_hora_local() {
        // 2026-03-08: Nova York pula de 02:00 EST para 03:00 EDT (-5 → -4).
        // "0 12 * * *" é meio-dia local: 17:00Z antes da virada, 16:00Z depois.
        let s = CronSchedule::new("0 12 * * *", "America/New_York").unwrap();
        let antes = s.next_after(utc(2026, 3, 7, 0, 0)).unwrap();
        assert_eq!(antes, utc(2026, 3, 7, 17, 0));
        let depois = s.next_after(antes).unwrap();
        assert_eq!(depois, utc(2026, 3, 8, 16, 0));
        // O intervalo entre as duas execuções é de 23 h reais.
        assert_eq!(depois - antes, Duration::hours(23));
    }

    #[test]
    fn dst_outono_new_york_mantem_hora_local() {
        // 2026-11-01: Nova York volta de 02:00 EDT para 01:00 EST (-4 → -5).
        let s = CronSchedule::new("0 12 * * *", "America/New_York").unwrap();
        let antes = s.next_after(utc(2026, 10, 31, 0, 0)).unwrap();
        assert_eq!(antes, utc(2026, 10, 31, 16, 0));
        let depois = s.next_after(antes).unwrap();
        assert_eq!(depois, utc(2026, 11, 1, 17, 0));
        // O dia tem 25 h reais.
        assert_eq!(depois - antes, Duration::hours(25));
    }

    #[test]
    fn dst_primavera_hora_inexistente_nao_e_perdida_nem_duplicada() {
        // 02:30 local não existe em 2026-03-08 em Nova York. O dia deve ter, no máximo, uma
        // execução (nunca duas) e a sequência deve continuar normal no dia seguinte.
        let s = CronSchedule::new("30 2 * * *", "America/New_York").unwrap();
        let dia7 = s.next_after(utc(2026, 3, 7, 0, 0)).unwrap();
        assert_eq!(dia7, utc(2026, 3, 7, 7, 30)); // 02:30 EST
        let ocorrencias = s
            .occurrences_between(utc(2026, 3, 7, 8, 0), utc(2026, 3, 9, 7, 0), 10)
            .unwrap();
        // O disparo da hora inexistente não se perde: roda na primeira hora válida (03:00 EDT =
        // 07:00Z) — exatamente uma vez — e o dia 9 volta ao horário normal (02:30 EDT = 06:30Z).
        assert_eq!(
            ocorrencias,
            vec![utc(2026, 3, 8, 7, 0), utc(2026, 3, 9, 6, 30)]
        );
    }

    #[test]
    fn dst_outono_hora_repetida_roda_uma_vez_por_dia() {
        // 01:30 local ocorre duas vezes em 2026-11-01 (EDT e EST). Um cron diário não pode
        // disparar duas vezes no mesmo dia local.
        let s = CronSchedule::new("30 1 * * *", "America/New_York").unwrap();
        let ocorrencias = s
            .occurrences_between(utc(2026, 10, 31, 0, 0), utc(2026, 11, 3, 0, 0), 10)
            .unwrap();
        let dia1: Vec<_> = ocorrencias
            .iter()
            .filter(|t| **t >= utc(2026, 11, 1, 4, 0) && **t < utc(2026, 11, 2, 5, 0))
            .collect();
        assert_eq!(
            dia1.len(),
            1,
            "uma única execução em 2026-11-01: {ocorrencias:?}"
        );
    }

    #[test]
    fn ocorrencias_entre_respeita_intervalo_fechado_e_limite() {
        let s = CronSchedule::new("0 * * * *", "UTC").unwrap();
        let todas = s
            .occurrences_between(utc(2026, 1, 1, 0, 0), utc(2026, 1, 1, 5, 0), 100)
            .unwrap();
        assert_eq!(todas.len(), 6); // 00:00 … 05:00, extremos inclusos
        let limitadas = s
            .occurrences_between(utc(2026, 1, 1, 0, 0), utc(2026, 1, 1, 5, 0), 3)
            .unwrap();
        assert_eq!(limitadas.len(), 3);
        assert!(s
            .occurrences_between(utc(2026, 1, 2, 0, 0), utc(2026, 1, 1, 0, 0), 3)
            .unwrap()
            .is_empty());
    }
}
