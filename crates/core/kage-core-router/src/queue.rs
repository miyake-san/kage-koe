//! Porta da fila durável (`DurableJobQueue`) e implementação em memória para testes.
//!
//! O `ResilientRouter` usa esta porta para nunca perder trabalho: quando todos os provedores
//! falham e a política é durável, o job é enfileirado para uma tentativa posterior. A implementação
//! persistente em SQLite (`SqliteRouterJobQueue` sobre `router_jobs`) fica em `kage-core-storage`
//! (onda 2), mantendo `kage-core-router` sem `rusqlite`/`reqwest` (RFC 07 §1.2.1).

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::PrivacyProfile;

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

/// Erro de persistência da fila durável (vira `ExhaustedAndQueueFailed` no router).
#[derive(Debug, Error)]
pub enum QueueError {
    #[error("erro de persistência na fila durável: {0}")]
    Backend(String),
}

/// Porta abstrata da fila durável. Implementações: em memória (aqui) e SQLite (`kage-core-storage`).
#[async_trait]
pub trait DurableJobQueue: Send + Sync {
    async fn enqueue(&self, job: RouterJob) -> Result<(), QueueError>;
    /// Claim jobs `Pending`/`RetryScheduled` vencidos como `InProgress`, atômico, com lease.
    async fn claim_due_jobs(
        &self,
        domain: RouteDomain,
        limit: usize,
        lease_until_ms: i64,
    ) -> Result<Vec<RouterJob>, QueueError>;
    async fn mark_completed(&self, job_id: Uuid) -> Result<(), QueueError>;
    async fn schedule_retry(
        &self,
        job_id: Uuid,
        next_attempt_at_ms: i64,
        error_summary: &str,
    ) -> Result<(), QueueError>;
    async fn mark_dead_letter(&self, job_id: Uuid, error_summary: &str) -> Result<(), QueueError>;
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
        lease_until_ms: i64,
    ) -> Result<Vec<RouterJob>, QueueError> {
        let mut map = self.jobs.lock().unwrap();
        let mut due: Vec<Uuid> = map
            .values()
            .filter(|j| {
                j.domain == domain
                    && matches!(
                        j.status,
                        RouterJobStatus::Pending | RouterJobStatus::RetryScheduled
                    )
                    && j.next_attempt_at_ms <= lease_until_ms
            })
            .map(|j| j.id)
            .collect();
        due.sort_by_key(|id| map[id].next_attempt_at_ms);
        due.truncate(limit.max(1));
        let mut out = Vec::with_capacity(due.len());
        for id in due {
            if let Some(job) = map.get_mut(&id) {
                if job.status == RouterJobStatus::Pending
                    || job.status == RouterJobStatus::RetryScheduled
                {
                    job.status = RouterJobStatus::InProgress;
                    job.lease_until_ms = Some(lease_until_ms);
                    job.attempts += 1;
                    out.push(job.clone());
                }
            }
        }
        Ok(out)
    }

    async fn mark_completed(&self, job_id: Uuid) -> Result<(), QueueError> {
        let mut map = self.jobs.lock().unwrap();
        if let Some(job) = map.get_mut(&job_id) {
            job.status = RouterJobStatus::Completed;
            job.lease_until_ms = None;
        }
        Ok(())
    }

    async fn schedule_retry(
        &self,
        job_id: Uuid,
        next_attempt_at_ms: i64,
        error_summary: &str,
    ) -> Result<(), QueueError> {
        let mut map = self.jobs.lock().unwrap();
        if let Some(job) = map.get_mut(&job_id) {
            job.status = RouterJobStatus::RetryScheduled;
            job.next_attempt_at_ms = next_attempt_at_ms;
            job.last_error = Some(error_summary.to_string());
            job.lease_until_ms = None;
        }
        Ok(())
    }

    async fn mark_dead_letter(&self, job_id: Uuid, error_summary: &str) -> Result<(), QueueError> {
        let mut map = self.jobs.lock().unwrap();
        if let Some(job) = map.get_mut(&job_id) {
            job.status = RouterJobStatus::DeadLetter;
            job.last_error = Some(error_summary.to_string());
            job.lease_until_ms = None;
        }
        Ok(())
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
        let claimed = q.claim_due_jobs(RouteDomain::Llm, 10, 2_000).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].status, RouterJobStatus::InProgress);
        q.mark_completed(id).await.unwrap();
        assert_eq!(q.get(id).unwrap().status, RouterJobStatus::Completed);
    }

    #[tokio::test]
    async fn claim_skips_jobs_not_yet_due() {
        let q = InMemoryJobQueue::new();
        q.enqueue(job("k3")).await.unwrap(); // next_attempt_at = 1000
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 10, 500)
            .await
            .unwrap()
            .is_empty());
        let claimed = q.claim_due_jobs(RouteDomain::Llm, 10, 1_000).await.unwrap();
        assert_eq!(claimed.len(), 1);
    }

    #[tokio::test]
    async fn retry_then_dead_letter() {
        let q = InMemoryJobQueue::new();
        let j = job("k4");
        let id = j.id;
        q.enqueue(j).await.unwrap();
        q.schedule_retry(id, 5_000, "transiente").await.unwrap();
        assert_eq!(q.get(id).unwrap().status, RouterJobStatus::RetryScheduled);
        q.mark_dead_letter(id, "exaustão").await.unwrap();
        assert_eq!(q.get(id).unwrap().status, RouterJobStatus::DeadLetter);
    }
}
