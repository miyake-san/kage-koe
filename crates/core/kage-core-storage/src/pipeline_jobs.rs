//! Fila outbox de pós-sessão (`pipeline_jobs`): `enqueue`, `claim` com lease,
//! `complete`, `fail_retryable` com backoff exponencial e `dead_letter`.
//!
//! Tudo passa pelo ator escritor único de [`crate::Database`]. O relógio é injetável
//! para que os testes sejam determinísticos.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{Database, StorageError};

/// Um job da fila outbox, espelho de uma linha de `pipeline_jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineJob {
    pub id: Uuid,
    pub job_kind: String,
    pub session_id: Uuid,
    pub dedupe_key: String,
    pub payload_json: Value,
    pub status: JobStatus,
    pub priority: i32,
    pub attempts: u32,
    pub max_attempts: u32,
    pub next_attempt_at_ms: i64,
    pub locked_by: Option<String>,
    pub locked_until_ms: Option<i64>,
    pub last_error: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Pending,
    Running,
    Succeeded,
    FailedRetryable,
    DeadLetter,
}

impl JobStatus {
    fn from_str(s: &str) -> Result<Self, StorageError> {
        match s {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            "succeeded" => Ok(Self::Succeeded),
            "failed_retryable" => Ok(Self::FailedRetryable),
            "dead_letter" => Ok(Self::DeadLetter),
            other => Err(StorageError::Database(format!(
                "status de job desconhecido: {other}"
            ))),
        }
    }
}

/// Fila de jobs duráveis de pós-sessão (outbox atrás de `finalize_session`).
#[async_trait]
pub trait PipelineJobQueue: Send + Sync {
    /// Enfileira um job (idempotente por `dedupe_key`). Devolve o `id` do job.
    async fn enqueue(
        &self,
        job_kind: &str,
        session_id: Uuid,
        dedupe_key: &str,
        payload: &Value,
        priority: i32,
    ) -> Result<Uuid, StorageError>;

    /// Marca até `limit` jobs pendentes (ou de retry vencidos) como `running`,
    /// com um lease de posse, e os devolve.
    async fn claim(&self, limit: usize) -> Result<Vec<PipelineJob>, StorageError>;

    /// Marca o job como `succeeded` e libera o lease.
    async fn complete(&self, id: Uuid) -> Result<(), StorageError>;

    /// Registra uma falha recuperável: backoff exponencial com jitter. Quando
    /// `attempts` atinge `max_attempts`, o job vai para `dead_letter`.
    async fn fail_retryable(&self, id: Uuid, error: &str) -> Result<(), StorageError>;
}

/// Implementação em SQLite da [`PipelineJobQueue`], sobre o ator escritor único.
#[derive(Clone)]
pub struct SqlitePipelineJobQueue {
    db: Database,
    /// Relógio injetável (epoch ms). Default: `Utc::now().timestamp_millis()`.
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Base do backoff exponencial (ms). `fail_retryable` usa `base * 2^attempts`.
    base_backoff_ms: u64,
}

impl SqlitePipelineJobQueue {
    pub fn new(db: Database) -> Self {
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| Utc::now().timestamp_millis());
        Self {
            db,
            clock,
            base_backoff_ms: 1_000,
        }
    }

    /// Relógio injetável (testes determinísticos).
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_base_backoff_ms(mut self, base_backoff_ms: u64) -> Self {
        self.base_backoff_ms = base_backoff_ms;
        self
    }

    fn now_ms(&self) -> i64 {
        (self.clock)()
    }
}

#[async_trait]
impl PipelineJobQueue for SqlitePipelineJobQueue {
    async fn enqueue(
        &self,
        job_kind: &str,
        session_id: Uuid,
        dedupe_key: &str,
        payload: &Value,
        priority: i32,
    ) -> Result<Uuid, StorageError> {
        let id = Uuid::new_v4();
        let now = self.now_ms();
        let payload_json = serde_json::to_string(payload)?;
        let id_text = id.to_string();
        let session_text = session_id.to_string();
        let job_kind_owned = job_kind.to_string();
        let dedupe_owned = dedupe_key.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "INSERT INTO pipeline_jobs (
                        id, job_kind, session_id, dedupe_key, payload_json, status,
                        priority, attempts, max_attempts, next_attempt_at_ms,
                        created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, 0, 5, ?7, ?7, ?7)
                     ON CONFLICT(dedupe_key) DO NOTHING",
                    params![
                        id_text,
                        job_kind_owned,
                        session_text,
                        dedupe_owned,
                        payload_json,
                        priority,
                        now
                    ],
                )?;
                Ok(())
            })
            .await?;
        Ok(id)
    }

    async fn claim(&self, limit: usize) -> Result<Vec<PipelineJob>, StorageError> {
        let now = self.now_ms();
        let locked_by = format!("claim-{}", Uuid::new_v4());
        let locked_until = now + 300_000; // lease de 5 minutos
        let jobs = self
            .db
            .write(move |c| {
                let tx = c.transaction()?;
                let out = {
                    let mut claim = tx.prepare_cached(
                        "UPDATE pipeline_jobs
                         SET status = 'running', locked_by = ?2, locked_until_ms = ?3, updated_at_ms = ?4
                         WHERE id IN (
                             SELECT id FROM pipeline_jobs
                             WHERE status IN ('pending', 'failed_retryable')
                               AND next_attempt_at_ms <= ?1
                             ORDER BY priority ASC, next_attempt_at_ms ASC
                             LIMIT ?5
                         )
                         RETURNING id, job_kind, session_id, dedupe_key, payload_json, status,
                                  priority, attempts, max_attempts, next_attempt_at_ms,
                                  locked_by, locked_until_ms, last_error, created_at_ms, updated_at_ms",
                    )?;
                    let rows = claim.query_map(params![now, locked_by, locked_until, now, limit as i64], row_to_job)?;
                    rows.collect::<Result<Vec<_>, _>>()
                        .map_err(|e| StorageError::Database(e.to_string()))?
                };
                tx.commit()?;
                Ok(out)
            })
            .await?;
        Ok(jobs)
    }

    async fn complete(&self, id: Uuid) -> Result<(), StorageError> {
        let now = self.now_ms();
        let id_text = id.to_string();
        self.db
            .write(move |c| {
                let changes = c.execute(
                    "UPDATE pipeline_jobs
                     SET status = 'succeeded', locked_by = NULL, locked_until_ms = NULL, updated_at_ms = ?2
                     WHERE id = ?1 AND status = 'running'",
                    params![id_text, now],
                )?;
                if changes == 0 {
                    return Err(StorageError::Database(format!(
                        "job {id} não está em `running` (já concluído ou sem lease)"
                    )));
                }
                Ok(())
            })
            .await
    }

    async fn fail_retryable(&self, id: Uuid, error: &str) -> Result<(), StorageError> {
        let now = self.now_ms();
        let id_text = id.to_string();
        let base = self.base_backoff_ms as i64;
        let err_owned = error.to_string();
        self.db
            .write(move |c| {
                // `IMMEDIATE`: começa por uma leitura, e a passagem para escrita não espera a trava.
                let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let (attempts, max_attempts) = {
                    let mut stmt = tx.prepare(
                        "SELECT attempts, max_attempts FROM pipeline_jobs WHERE id = ?1",
                    )?;
                    stmt.query_row(params![id_text], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, u32>(1)?)))?
                };
                let next_attempts = attempts + 1;
                if next_attempts >= max_attempts {
                    tx.execute(
                        "UPDATE pipeline_jobs
                         SET status = 'dead_letter', locked_by = NULL, locked_until_ms = NULL,
                            last_error = ?2, attempts = ?3, updated_at_ms = ?4
                         WHERE id = ?1",
                        params![id_text, err_owned, next_attempts, now],
                    )?;
                } else {
                    let backoff = base * (1i64 << next_attempts).min(3_600_000);
                    let jitter = (fastrand_range(now) % 250) as i64;
                    let next_attempt_at = now + backoff + jitter;
                    tx.execute(
                        "UPDATE pipeline_jobs
                         SET status = 'failed_retryable', locked_by = NULL, locked_until_ms = NULL,
                            last_error = ?2, attempts = ?3, next_attempt_at_ms = ?4, updated_at_ms = ?5
                         WHERE id = ?1",
                        params![id_text, err_owned, next_attempts, next_attempt_at, now],
                    )?;
                }
                tx.commit()?;
                Ok(())
            })
            .await
    }
}

fn row_to_job(r: &rusqlite::Row<'_>) -> Result<PipelineJob, rusqlite::Error> {
    let to_sql_err = |e: StorageError| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    };
    Ok(PipelineJob {
        id: parse_uuid_str(&r.get::<_, String>(0)?).map_err(to_sql_err)?,
        job_kind: r.get(1)?,
        session_id: parse_uuid_str(&r.get::<_, String>(2)?).map_err(to_sql_err)?,
        dedupe_key: r.get(3)?,
        payload_json: serde_json::from_str(&r.get::<_, String>(4)?)
            .map_err(StorageError::Json)
            .map_err(to_sql_err)?,
        status: JobStatus::from_str(&r.get::<_, String>(5)?).map_err(to_sql_err)?,
        priority: r.get(6)?,
        attempts: r.get::<_, u32>(7)?,
        max_attempts: r.get::<_, u32>(8)?,
        next_attempt_at_ms: r.get(9)?,
        locked_by: r.get(10)?,
        locked_until_ms: r.get(11)?,
        last_error: r.get(12)?,
        created_at_ms: r.get(13)?,
        updated_at_ms: r.get(14)?,
    })
}

fn parse_uuid_str(s: &str) -> Result<Uuid, StorageError> {
    Uuid::parse_str(s).map_err(|e| StorageError::Database(format!("UUID inválido: {e}")))
}

/// Número pseudo-aleatório determinístico o suficiente para jitter sem nova dependência.
fn fastrand_range(seed: i64) -> u64 {
    let mut x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407) as u64;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    x.wrapping_mul(2685821657735998081) % 1000
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::RuntimeMode;
    use crate::WorkspacePaths;
    use std::path::Path;
    use std::sync::atomic::{AtomicI64, Ordering};

    fn queue(root: &Path) -> (SqlitePipelineJobQueue, Database) {
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.to_path_buf());
        let db = Database::open(&paths.sqlite_path, 1).unwrap();
        (SqlitePipelineJobQueue::new(db.clone()), db)
    }

    /// `pipeline_jobs.session_id` tem FK para `sessions.id`: cria uma linha de sessão mínima
    /// para que o enqueue seja válido.
    async fn insert_session(db: &Database, session_id: Uuid) {
        let now = Utc::now().to_rfc3339();
        let id = session_id.to_string();
        db.write(move |c| {
            c.execute(
                "INSERT INTO sessions (id, slug, dir_path, title, started_at, capture_mode, audio_format,
                    attendees_json, attendees_text, tags_json, tags_text, privacy_profile, status,
                    metadata_updated_at, created_at, updated_at)
                 VALUES (?1, 'sess', ?3, 'Sessão de teste', ?2, 'MeetingDualTrack', 'flac', '[]', '', '[]', '',
                    'HybridWithLocalFallback', 'completed', ?2, ?2, ?2)",
                params![id, now, format!("/{id}")],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    }

    fn payload() -> Value {
        serde_json::json!({ "session_id": "00000000-0000-0000-0000-000000000000" })
    }

    #[tokio::test]
    async fn enqueue_claim_complete_roundtrip() {
        let root = tempfile::tempdir().unwrap();
        let (q, db) = queue(root.path());
        let session = Uuid::new_v4();
        insert_session(&db, session).await;
        let id = q
            .enqueue("summarize_session", session, "sess-1", &payload(), 100)
            .await
            .unwrap();
        let jobs = q.claim(10).await.unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, id);
        assert_eq!(jobs[0].status, JobStatus::Running);
        assert!(jobs[0].locked_by.is_some());
        assert!(jobs[0].locked_until_ms.is_some());
        q.complete(id).await.unwrap();
        // Já completo: não volta mais na fila.
        let jobs = q.claim(10).await.unwrap();
        assert!(jobs.is_empty());
    }

    #[tokio::test]
    async fn claim_leases_only_once() {
        let root = tempfile::tempdir().unwrap();
        let (q, db) = queue(root.path());
        let session = Uuid::new_v4();
        insert_session(&db, session).await;
        q.enqueue("summarize_session", session, "sess-1", &payload(), 100)
            .await
            .unwrap();
        let first = q.claim(10).await.unwrap();
        assert_eq!(first.len(), 1);
        // Lease ainda vigente: segunda claim não devolve o mesmo job.
        let second = q.claim(10).await.unwrap();
        assert!(second.is_empty());
    }

    #[tokio::test]
    async fn fail_retryable_waits_for_another_writer() {
        let root = tempfile::tempdir().unwrap();
        let (q, db) = queue(root.path());
        let session = Uuid::new_v4();
        insert_session(&db, session).await;
        q.enqueue("summarize_session", session, "k", &payload(), 1)
            .await
            .unwrap();
        let job = q.claim(1).await.unwrap().remove(0);
        let other = crate::db::test_support::hold_write_lock(db.path());
        q.fail_retryable(job.id, "503").await.unwrap();
        other.join().unwrap();
    }

    #[tokio::test]
    async fn fail_retryable_backs_off_and_dead_letters_after_max() {
        let root = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicI64::new(1_000_000_000_000));
        let clock_now = Arc::clone(&now);
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> =
            Arc::new(move || clock_now.fetch_add(1, Ordering::SeqCst));
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().to_path_buf());
        let db = Database::open(&paths.sqlite_path, 1).unwrap();
        let q = SqlitePipelineJobQueue::new(db.clone())
            .with_clock(clock)
            .with_base_backoff_ms(1_000);
        let session = Uuid::new_v4();
        insert_session(&db, session).await;
        let id = q
            .enqueue("convert_artifact", session, "sess-2", &payload(), 100)
            .await
            .unwrap();

        // max_attempts default = 5: 4 ciclos de claim + fail_retryable (backoff crescente);
        // a 5ª falha leva a dead_letter e nunca mais volta à fila.
        for n in 1..=4 {
            let job = q.claim(1).await.unwrap();
            assert_eq!(job.len(), 1, "ciclo {n}: job deve estar na fila");
            assert_eq!(job[0].status, JobStatus::Running);
            q.complete(job[0].id).await.unwrap();
            q.fail_retryable(id, "transiente").await.unwrap();
            // Backoff futuro: ainda não está disponível para nova claim.
            assert!(
                q.claim(1).await.unwrap().is_empty(),
                "ciclo {n}: retry ainda no prazo"
            );
            // Avança o relógio bastante além do backoff (base * 2^n máx. ~16 s + jitter < 250 ms).
            now.store(
                1_000_000_000_000 + (n as i64 + 1) * 200_000,
                Ordering::SeqCst,
            );
        }
        q.fail_retryable(id, "transiente").await.unwrap();
        assert!(
            q.claim(1).await.unwrap().is_empty(),
            "após max_attempts o job é dead_letter"
        );
        let id_for_read = id.to_string();
        let status: String =
            q.db.read(move |c| {
                let mut stmt = c.prepare("SELECT status FROM pipeline_jobs WHERE id = ?1")?;
                let status: String = stmt.query_row(params![id_for_read], |r| r.get(0))?;
                Ok(status)
            })
            .await
            .unwrap();
        assert_eq!(status, "dead_letter");
    }

    #[tokio::test]
    async fn failed_retryable_only_claims_after_next_attempt() {
        let root = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicI64::new(1_000_000_000_000));
        let clock_now = Arc::clone(&now);
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> =
            Arc::new(move || clock_now.fetch_add(1, Ordering::SeqCst));
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().to_path_buf());
        let db = Database::open(&paths.sqlite_path, 1).unwrap();
        let q = SqlitePipelineJobQueue::new(db.clone())
            .with_clock(clock)
            .with_base_backoff_ms(1_000);
        let session = Uuid::new_v4();
        insert_session(&db, session).await;
        let id = q
            .enqueue("stt_reprocess", session, "sess-3", &payload(), 100)
            .await
            .unwrap();
        q.fail_retryable(id, "429").await.unwrap();
        assert!(
            q.claim(1).await.unwrap().is_empty(),
            "retry vencido não é claimado antes do prazo"
        );
        now.store(1_000_000_000_000 + 5_000, Ordering::SeqCst); // 5 s > backoff ~2 s + jitter < 250 ms
        let jobs = q.claim(1).await.unwrap();
        assert_eq!(jobs.len(), 1);
    }
}
