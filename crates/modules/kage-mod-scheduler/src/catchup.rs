//! Política de catch-up coalescido pós-hibernação (RFC 04 §3.4.2).
//!
//! Se o computador ficou suspenso e perdeu `N` disparos de um job, o resultado é **uma única**
//! rodada (`CatchUp`) que cobre a janela inteira — nunca `N` execuções redundantes. Cada plano
//! carrega o `trigger_key` (a última ocorrência devida), que serve de base para o `dedupe_key`
//! dos jobs de workflow (RFC 08 §4.1/§4.2): disparos coalescidos compartilham a mesma chave.

use chrono::{DateTime, Duration, Utc};

use crate::cron::CronSchedule;
use crate::error::SchedulerError;

/// Quem disparou a rodada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunTrigger {
    /// Disparo no horário (dentro da tolerância).
    Scheduled,
    /// Rodada única que cobre disparos perdidos (`trigger_kind = 'catch_up'`).
    CatchUp,
}

/// Parâmetros da decisão de catch-up.
#[derive(Debug, Clone, Copy)]
pub struct CatchUpPolicy {
    /// `catch_up_on_wake` do job.
    pub catch_up_on_wake: bool,
    /// Atraso tolerado para ainda contar como disparo normal. O loop do agendador acorda a
    /// cada 30–60 s (RFC 04 §3.4.1), então alguns minutos de folga não são "janela perdida".
    pub grace: Duration,
    /// Teto da contagem de disparos perdidos (evita varrer milhões de ocorrências).
    pub max_counted: usize,
}

impl CatchUpPolicy {
    pub fn new(catch_up_on_wake: bool) -> Self {
        Self {
            catch_up_on_wake,
            grace: Duration::minutes(5),
            max_counted: 10_000,
        }
    }
}

/// Decisão para um job num instante `now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DuePlan {
    /// `next_run_at` ainda está no futuro.
    NotDue { next_run_at: DateTime<Utc> },
    /// Executar **uma vez**.
    Run {
        trigger: RunTrigger,
        /// Quantos disparos estavam devidos (≥ 1; truncado em `max_counted`).
        missed: usize,
        /// Última ocorrência devida: chave de idempotência da rodada coalescida.
        trigger_key: DateTime<Utc>,
        /// Início da janela de sessões elegíveis (última exportação bem-sucedida), se conhecida.
        eligible_since: Option<DateTime<Utc>>,
        /// Próximo `next_run_at` a gravar depois da rodada.
        next_run_at: DateTime<Utc>,
    },
    /// Janela perdida e `catch_up_on_wake = false`: registra `skipped_missed_window` e avança.
    SkipMissedWindow {
        missed: usize,
        next_run_at: DateTime<Utc>,
    },
}

/// Decide o que fazer com um job habilitado cujo `next_run_at` armazenado é `next_run_at`.
pub fn plan_due(
    schedule: &CronSchedule,
    next_run_at: DateTime<Utc>,
    last_run_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    policy: CatchUpPolicy,
) -> Result<DuePlan, SchedulerError> {
    if next_run_at > now {
        return Ok(DuePlan::NotDue { next_run_at });
    }

    let due = schedule.occurrences_between(next_run_at, now, policy.max_counted.max(1))?;
    // `next_run_at` pode ser um valor antigo que não cai numa ocorrência exata (expressão
    // editada depois de gravar): ainda assim há pelo menos um disparo devido.
    let missed = due.len().max(1);
    // A última ocorrência devida vem direto do cron: continua correta mesmo quando a contagem
    // acima foi truncada em `max_counted`.
    let trigger_key = schedule
        .latest_at_or_before(now)
        .filter(|latest| *latest >= next_run_at)
        .unwrap_or(next_run_at);
    let next = schedule.next_after(now)?;
    let on_time = missed == 1 && now - trigger_key <= policy.grace;

    if on_time {
        return Ok(DuePlan::Run {
            trigger: RunTrigger::Scheduled,
            missed,
            trigger_key,
            eligible_since: last_run_at,
            next_run_at: next,
        });
    }
    if policy.catch_up_on_wake {
        return Ok(DuePlan::Run {
            trigger: RunTrigger::CatchUp,
            missed,
            trigger_key,
            eligible_since: last_run_at,
            next_run_at: next,
        });
    }
    Ok(DuePlan::SkipMissedWindow {
        missed,
        next_run_at: next,
    })
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;
    use crate::clock::{Clock, ManualClock};

    fn utc(y: i32, m: u32, d: u32, h: u32, mi: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, mi, 0).unwrap()
    }

    fn horario() -> CronSchedule {
        CronSchedule::new("0 * * * *", "UTC").unwrap()
    }

    #[test]
    fn nao_vencido_continua_agendado() {
        let plano = plan_due(
            &horario(),
            utc(2026, 1, 1, 10, 0),
            None,
            utc(2026, 1, 1, 9, 59),
            CatchUpPolicy::new(true),
        )
        .unwrap();
        assert_eq!(
            plano,
            DuePlan::NotDue {
                next_run_at: utc(2026, 1, 1, 10, 0)
            }
        );
    }

    #[test]
    fn disparo_pontual_e_scheduled() {
        let plano = plan_due(
            &horario(),
            utc(2026, 1, 1, 10, 0),
            None,
            utc(2026, 1, 1, 10, 1),
            CatchUpPolicy::new(true),
        )
        .unwrap();
        assert_eq!(
            plano,
            DuePlan::Run {
                trigger: RunTrigger::Scheduled,
                missed: 1,
                trigger_key: utc(2026, 1, 1, 10, 0),
                eligible_since: None,
                next_run_at: utc(2026, 1, 1, 11, 0),
            }
        );
    }

    #[test]
    fn suspensao_com_varios_disparos_perdidos_roda_uma_unica_vez() {
        // Relógio simulado: o job estava agendado para 10:00, o notebook dormiu e acordou
        // 5 h 20 min depois, tendo perdido 10:00, 11:00, 12:00, 13:00, 14:00 e 15:00.
        let clock = ManualClock::new(utc(2026, 1, 1, 9, 30));
        let schedule = horario();
        let last_run = Some(utc(2026, 1, 1, 9, 0));
        let mut next_run_at = utc(2026, 1, 1, 10, 0);
        let politica = CatchUpPolicy::new(true);

        // Antes da suspensão nada é devido.
        assert!(matches!(
            plan_due(&schedule, next_run_at, last_run, clock.now(), politica).unwrap(),
            DuePlan::NotDue { .. }
        ));

        // Suspensão: o relógio salta sem que nenhum ciclo rode.
        clock.set(utc(2026, 1, 1, 15, 20));

        let mut execucoes = 0;
        // Vários ciclos do loop depois de acordar: só o primeiro executa.
        for _ in 0..5 {
            match plan_due(&schedule, next_run_at, last_run, clock.now(), politica).unwrap() {
                DuePlan::Run {
                    trigger,
                    missed,
                    trigger_key,
                    eligible_since,
                    next_run_at: proximo,
                } => {
                    execucoes += 1;
                    assert_eq!(trigger, RunTrigger::CatchUp);
                    assert_eq!(missed, 6);
                    assert_eq!(trigger_key, utc(2026, 1, 1, 15, 0));
                    assert_eq!(eligible_since, last_run);
                    assert_eq!(proximo, utc(2026, 1, 1, 16, 0));
                    next_run_at = proximo;
                }
                DuePlan::NotDue { .. } => {}
                outro => panic!("plano inesperado: {outro:?}"),
            }
            clock.advance(Duration::seconds(60));
        }
        assert_eq!(execucoes, 1, "catch-up coalescido: exatamente uma rodada");
    }

    #[test]
    fn sem_catch_up_registra_janela_perdida_e_avanca() {
        let plano = plan_due(
            &horario(),
            utc(2026, 1, 1, 10, 0),
            None,
            utc(2026, 1, 1, 15, 20),
            CatchUpPolicy::new(false),
        )
        .unwrap();
        assert_eq!(
            plano,
            DuePlan::SkipMissedWindow {
                missed: 6,
                next_run_at: utc(2026, 1, 1, 16, 0),
            }
        );
    }

    #[test]
    fn sem_catch_up_disparo_dentro_da_tolerancia_ainda_roda() {
        let plano = plan_due(
            &horario(),
            utc(2026, 1, 1, 10, 0),
            None,
            utc(2026, 1, 1, 10, 2),
            CatchUpPolicy::new(false),
        )
        .unwrap();
        assert!(matches!(
            plano,
            DuePlan::Run {
                trigger: RunTrigger::Scheduled,
                ..
            }
        ));
    }

    #[test]
    fn um_unico_disparo_muito_atrasado_conta_como_catch_up() {
        let plano = plan_due(
            &horario(),
            utc(2026, 1, 1, 10, 0),
            None,
            utc(2026, 1, 1, 10, 45),
            CatchUpPolicy::new(true),
        )
        .unwrap();
        assert!(matches!(
            plano,
            DuePlan::Run {
                trigger: RunTrigger::CatchUp,
                missed: 1,
                ..
            }
        ));
    }

    #[test]
    fn contagem_de_perdidos_respeita_o_teto() {
        let por_minuto = CronSchedule::new("* * * * *", "UTC").unwrap();
        let politica = CatchUpPolicy {
            max_counted: 50,
            ..CatchUpPolicy::new(true)
        };
        let plano = plan_due(
            &por_minuto,
            utc(2026, 1, 1, 0, 0),
            None,
            utc(2026, 1, 20, 0, 0),
            politica,
        )
        .unwrap();
        match plano {
            DuePlan::Run {
                missed,
                trigger_key,
                ..
            } => {
                assert_eq!(missed, 50);
                // A chave continua sendo a última ocorrência real, não a 50ª.
                assert_eq!(trigger_key, utc(2026, 1, 20, 0, 0));
            }
            outro => panic!("plano inesperado: {outro:?}"),
        }
    }
}
