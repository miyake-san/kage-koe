//! Porta da fila durável (`DurableJobQueue`) e implementação em memória para testes.
//!
//! O `ResilientRouter` usa esta porta para nunca perder trabalho: quando todos os provedores
//! falham e a política é durável, o job é enfileirado para uma tentativa posterior. A implementação
//! persistente em SQLite (`SqliteRouterJobQueue` sobre `router_jobs`) fica em `kage-core-storage`,
//! mantendo `kage-core-router` sem `rusqlite`/`reqwest` (RFC 07 §1.2.1).
//!
//! # Contrato (vale para as duas implementações)
//!
//! - **Vencimento × lease.** [`DurableJobQueue::claim_due_jobs`] recebe `now_ms` (o "agora" do
//!   chamador) e `lease_until_ms` (o prazo da posse que está sendo concedida) separados. Um job
//!   `Pending`/`RetryScheduled` sai quando `next_attempt_at_ms <= now_ms`; um job `InProgress` volta
//!   a sair quando o lease dele venceu (`lease_until_ms <= now_ms`, ou sem lease). Um
//!   `lease_until_ms <= now_ms` no próprio `claim` produz uma posse que já nasce vencida.
//! - **Teto de tentativas.** Cada `claim` conta uma tentativa (`attempts += 1`) e `attempts` nunca
//!   passa de `max_attempts`: um job sem tentativas restantes, que seria entregue de novo (lease
//!   vencido ou retry vencido), vai para `DeadLetter` em vez de sair no `claim`.
//! - **Fencing de posse.** `mark_completed`, `schedule_retry` e `mark_dead_letter` recebem o
//!   [`JobLease`] devolvido pelo `claim` e só têm efeito se o job ainda está `InProgress` com essa
//!   mesma posse (`attempts` + `lease_until_ms`). Se outro dono já o reivindicou (ou o job saiu de
//!   `InProgress`), a chamada devolve [`QueueError::LeaseLost`] e não altera nada. Um lease vencido
//!   que **ninguém** reivindicou ainda vale: o trabalho feito não é jogado fora.
//! - **Idempotência.** `enqueue` não duplica um `idempotency_key` já existente.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::PrivacyProfile;

/// Teto padrão de tentativas de um job de `router_jobs` (RFC 02 §6.6 e RFC 07 §3.3: `DEFAULT 12`
/// no DDL). É o valor que o `ResilientRouter` grava ao enfileirar, igual ao `DEFAULT` da coluna
/// `router_jobs.max_attempts`, para que haja um só padrão.
pub const DEFAULT_MAX_ATTEMPTS: u32 = 12;

/// Domínio de roteamento do job (espelha a coluna `router_jobs.domain`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteDomain {
    Stt,
    Llm,
    Tts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouterJobStatus {
    Pending,
    InProgress,
    RetryScheduled,
    Completed,
    DeadLetter,
}

/// Um job durável, espelho de uma linha de `router_jobs` (timestamps em epoch ms).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterJob {
    pub id: Uuid,
    pub domain: RouteDomain,
    pub idempotency_key: String,
    pub privacy_profile: PrivacyProfile,
    /// Ponteiro leve para o payload em disco (RFC 07 §3.3: zero BLOB de PCM na fila).
    pub payload_ref_json: String,
    pub status: RouterJobStatus,
    pub attempts: u32,
    pub max_attempts: u32,
    pub next_attempt_at_ms: i64,
    pub lease_until_ms: Option<i64>,
    pub last_error: Option<String>,
}

impl RouterJob {
    /// Posse deste job, quando ele veio de um `claim` (`InProgress` com lease).
    pub fn lease(&self) -> Option<JobLease> {
        if self.status != RouterJobStatus::InProgress {
            return None;
        }
        Some(JobLease {
            job_id: self.id,
            attempt: self.attempts,
            lease_until_ms: self.lease_until_ms?,
        })
    }
}

/// Identidade de uma posse (fencing token), devolvida pelo `claim` via [`RouterJob::lease`].
///
/// Não precisa de coluna nova: cada `claim` incrementa `attempts`, então o par
/// `(attempts, lease_until_ms)` de uma posse nunca se repete para o mesmo job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct JobLease {
    pub job_id: Uuid,
    /// Valor de `attempts` logo depois do `claim` que concedeu esta posse.
    pub attempt: u32,
    /// Prazo concedido no `claim`.
    pub lease_until_ms: i64,
}

/// Erro da fila durável (vira `ExhaustedAndQueueFailed` no router).
#[derive(Debug, Error)]
pub enum QueueError {
    #[error("erro de persistência na fila durável: {0}")]
    Backend(String),
    /// O chamador não detém mais a posse do job: outro dono o reivindicou depois que o lease
    /// venceu, ou o job já saiu de `InProgress` (concluído, reagendado, morto ou devolvido pelo
    /// `doctor`). Nada foi alterado.
    #[error("posse do job {job_id} perdida (lease reivindicado por outro dono ou job fora de in_progress)")]
    LeaseLost { job_id: Uuid },
}

/// Porta abstrata da fila durável. Implementações: em memória (aqui) e SQLite (`kage-core-storage`).
/// O contrato completo está na documentação do módulo.
#[async_trait]
pub trait DurableJobQueue: Send + Sync {
    async fn enqueue(&self, job: RouterJob) -> Result<(), QueueError>;
    /// Reivindica, de forma atômica, até `limit` jobs do `domain` vencidos em `now_ms`
    /// (`Pending`/`RetryScheduled` com `next_attempt_at_ms <= now_ms`, ou `InProgress` com lease
    /// vencido), do mais antigo ao mais novo. Cada um volta como `InProgress`, com
    /// `lease_until_ms` e `attempts + 1`; a posse é [`RouterJob::lease`].
    async fn claim_due_jobs(
        &self,
        domain: RouteDomain,
        limit: usize,
        now_ms: i64,
        lease_until_ms: i64,
    ) -> Result<Vec<RouterJob>, QueueError>;
    /// Conclui o job. [`QueueError::LeaseLost`] se a posse não é mais do chamador.
    async fn mark_completed(&self, lease: &JobLease) -> Result<(), QueueError>;
    /// Devolve o job para `RetryScheduled` em `next_attempt_at_ms`. [`QueueError::LeaseLost`] se a
    /// posse não é mais do chamador.
    async fn schedule_retry(
        &self,
        lease: &JobLease,
        next_attempt_at_ms: i64,
        error_summary: &str,
    ) -> Result<(), QueueError>;
    /// Manda o job para `DeadLetter`. [`QueueError::LeaseLost`] se a posse não é mais do chamador.
    async fn mark_dead_letter(
        &self,
        lease: &JobLease,
        error_summary: &str,
    ) -> Result<(), QueueError>;
}

/// `true` quando um job `InProgress` pode ser reentregue em `now_ms` (lease vencido ou ausente).
fn lease_expired(job: &RouterJob, now_ms: i64) -> bool {
    job.lease_until_ms.is_none_or(|until| until <= now_ms)
}

/// Implementação de referência em memória (testes isolados e prototipação).
#[derive(Default)]
pub struct InMemoryJobQueue {
    jobs: Mutex<HashMap<Uuid, RouterJob>>,
}

impl InMemoryJobQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.jobs.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.lock().unwrap().is_empty()
    }

    pub fn get(&self, id: Uuid) -> Option<RouterJob> {
        self.jobs.lock().unwrap().get(&id).cloned()
    }

    /// Todos os jobs (diagnóstico e testes), em ordem indefinida.
    pub fn jobs(&self) -> Vec<RouterJob> {
        self.jobs.lock().unwrap().values().cloned().collect()
    }

    /// Aplica `change` ao job se a posse `lease` ainda é a atual; senão, `LeaseLost`.
    fn with_lease(
        &self,
        lease: &JobLease,
        change: impl FnOnce(&mut RouterJob),
    ) -> Result<(), QueueError> {
        let mut map = self.jobs.lock().unwrap();
        match map.get_mut(&lease.job_id) {
            Some(job) if job.lease().as_ref() == Some(lease) => {
                change(job);
                Ok(())
            }
            _ => Err(QueueError::LeaseLost {
                job_id: lease.job_id,
            }),
        }
    }
}

#[async_trait]
impl DurableJobQueue for InMemoryJobQueue {
    async fn enqueue(&self, job: RouterJob) -> Result<(), QueueError> {
        // Idempotente por idempotency_key: não duplica.
        let mut map = self.jobs.lock().unwrap();
        if map
            .values()
            .any(|j| j.idempotency_key == job.idempotency_key)
        {
            return Ok(());
        }
        map.insert(job.id, job);
        Ok(())
    }

    async fn claim_due_jobs(
        &self,
        domain: RouteDomain,
        limit: usize,
        now_ms: i64,
        lease_until_ms: i64,
    ) -> Result<Vec<RouterJob>, QueueError> {
        let mut map = self.jobs.lock().unwrap();
        let mut due: Vec<Uuid> = Vec::new();
        for job in map.values_mut().filter(|j| j.domain == domain) {
            let deliverable = match job.status {
                RouterJobStatus::Pending | RouterJobStatus::RetryScheduled => {
                    job.next_attempt_at_ms <= now_ms
                }
                RouterJobStatus::InProgress => lease_expired(job, now_ms),
                RouterJobStatus::Completed | RouterJobStatus::DeadLetter => false,
            };
            if !deliverable {
                continue;
            }
            if job.attempts >= job.max_attempts {
                // Sem tentativas restantes: não é reentregue, vai para dead letter.
                let motivo = if job.status == RouterJobStatus::InProgress {
                    "lease expirado"
                } else {
                    "tentativas esgotadas"
                };
                job.status = RouterJobStatus::DeadLetter;
                job.last_error = Some(motivo.to_string());
                job.lease_until_ms = None;
                continue;
            }
            due.push(job.id);
        }
        due.sort_by_key(|id| map[id].next_attempt_at_ms);
        due.truncate(limit.max(1));
        let mut out = Vec::with_capacity(due.len());
        for id in due {
            if let Some(job) = map.get_mut(&id) {
                job.status = RouterJobStatus::InProgress;
                job.lease_until_ms = Some(lease_until_ms);
                job.attempts += 1;
                out.push(job.clone());
            }
        }
        Ok(out)
    }

    async fn mark_completed(&self, lease: &JobLease) -> Result<(), QueueError> {
        self.with_lease(lease, |job| {
            job.status = RouterJobStatus::Completed;
            job.lease_until_ms = None;
        })
    }

    async fn schedule_retry(
        &self,
        lease: &JobLease,
        next_attempt_at_ms: i64,
        error_summary: &str,
    ) -> Result<(), QueueError> {
        self.with_lease(lease, |job| {
            job.status = RouterJobStatus::RetryScheduled;
            job.next_attempt_at_ms = next_attempt_at_ms;
            job.last_error = Some(error_summary.to_string());
            job.lease_until_ms = None;
        })
    }

    async fn mark_dead_letter(
        &self,
        lease: &JobLease,
        error_summary: &str,
    ) -> Result<(), QueueError> {
        self.with_lease(lease, |job| {
            job.status = RouterJobStatus::DeadLetter;
            job.last_error = Some(error_summary.to_string());
            job.lease_until_ms = None;
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(key: &str) -> RouterJob {
        RouterJob {
            id: Uuid::new_v4(),
            domain: RouteDomain::Llm,
            idempotency_key: key.into(),
            privacy_profile: PrivacyProfile::HybridWithLocalFallback,
            payload_ref_json: "{}".into(),
            status: RouterJobStatus::Pending,
            attempts: 0,
            max_attempts: 5,
            next_attempt_at_ms: 1_000,
            lease_until_ms: None,
            last_error: None,
        }
    }

    #[tokio::test]
    async fn enqueue_is_idempotent_by_key() {
        let q = InMemoryJobQueue::new();
        q.enqueue(job("k1")).await.unwrap();
        q.enqueue(job("k1")).await.unwrap();
        assert_eq!(q.len(), 1);
    }

    #[tokio::test]
    async fn claim_moves_due_jobs_to_in_progress_and_marks_completed() {
        let q = InMemoryJobQueue::new();
        let j = job("k2");
        let id = j.id;
        q.enqueue(j).await.unwrap();
        let claimed = q
            .claim_due_jobs(RouteDomain::Llm, 10, 2_000, 62_000)
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].status, RouterJobStatus::InProgress);
        q.mark_completed(&claimed[0].lease().unwrap())
            .await
            .unwrap();
        assert_eq!(q.get(id).unwrap().status, RouterJobStatus::Completed);
    }

    #[tokio::test]
    async fn claim_skips_jobs_not_yet_due() {
        let q = InMemoryJobQueue::new();
        q.enqueue(job("k3")).await.unwrap(); // next_attempt_at = 1000
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 10, 500, 60_500)
            .await
            .unwrap()
            .is_empty());
        let claimed = q
            .claim_due_jobs(RouteDomain::Llm, 10, 1_000, 61_000)
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1);
    }

    #[tokio::test]
    async fn retry_then_dead_letter() {
        let q = InMemoryJobQueue::new();
        let j = job("k4");
        let id = j.id;
        q.enqueue(j).await.unwrap();
        let first = q
            .claim_due_jobs(RouteDomain::Llm, 1, 1_000, 2_000)
            .await
            .unwrap();
        q.schedule_retry(&first[0].lease().unwrap(), 5_000, "transiente")
            .await
            .unwrap();
        assert_eq!(q.get(id).unwrap().status, RouterJobStatus::RetryScheduled);
        let second = q
            .claim_due_jobs(RouteDomain::Llm, 1, 5_000, 6_000)
            .await
            .unwrap();
        q.mark_dead_letter(&second[0].lease().unwrap(), "exaustão")
            .await
            .unwrap();
        assert_eq!(q.get(id).unwrap().status, RouterJobStatus::DeadLetter);
    }

    #[test]
    fn lease_so_existe_para_job_em_andamento() {
        let mut j = job("k5");
        assert_eq!(j.lease(), None, "pending não tem posse");
        j.status = RouterJobStatus::InProgress;
        assert_eq!(j.lease(), None, "in_progress sem prazo não tem posse");
        j.lease_until_ms = Some(9);
        j.attempts = 3;
        assert_eq!(
            j.lease(),
            Some(JobLease {
                job_id: j.id,
                attempt: 3,
                lease_until_ms: 9
            })
        );
    }

    #[tokio::test]
    async fn posse_de_job_desconhecido_e_lease_lost() {
        let q = InMemoryJobQueue::new();
        let lease = JobLease {
            job_id: Uuid::new_v4(),
            attempt: 1,
            lease_until_ms: 10,
        };
        assert!(matches!(
            q.mark_completed(&lease).await,
            Err(QueueError::LeaseLost { job_id }) if job_id == lease.job_id
        ));
    }
}
