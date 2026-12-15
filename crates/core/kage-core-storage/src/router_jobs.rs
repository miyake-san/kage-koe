//! `SqliteRouterJobQueue`: implementação durável de [`kage_core_router::DurableJobQueue`] sobre a
//! tabela `router_jobs` (migração `core_storage` v2; RFC 07 §3.3).
//!
//! O contrato é o mesmo do `InMemoryJobQueue` de referência (um teste compartilhado roda contra as
//! duas implementações). Tudo passa pelo ator escritor único de [`Database`], então um `claim` é
//! atômico: duas chamadas concorrentes nunca devolvem o mesmo job.
//!
//! **Lease.** Um job `in_progress` cujo `lease_until_ms` já passou (o processo que o reivindicou
//! morreu ou travou) volta a ser reivindicável. "Já passou" é medido pelo relógio da fila
//! (injetável), não pelo argumento `lease_until_ms` do `claim`, que é o *novo* prazo do lease.
//! Se o lease venceu e `attempts >= max_attempts`, o job NÃO é reentregue: vai para `dead_letter`
//! com `last_error_msg = 'lease expirado'`.
//!
//! Limitações conhecidas (não implementadas aqui; dependem do contrato da trait/router):
//! - o argumento `lease_until_ms` tem duplo uso (limite de vencimento e prazo do lease);
//! - `mark_*`/`schedule_retry` não têm *fencing*: um worker que perdeu o lease ainda pode
//!   concluir/reagendar um job já reentregue a outro;
//! - o router gera `idempotency_key` no formato `exec-{now_ms}`, que pode colidir em duas
//!   execuções no mesmo milissegundo (o segundo `enqueue` vira no-op).
//!
//! Quirk herdado do contrato: o argumento `lease_until_ms` de `claim_due_jobs` também é o limite
//! de "vencimento" (`next_attempt_at_ms <= lease_until_ms`), exatamente como no `InMemoryJobQueue`.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use kage_core_router::{
    DurableJobQueue, PrivacyProfile, QueueError, RouteDomain, RouterJob, RouterJobStatus,
};
use rusqlite::params;
use uuid::Uuid;

use crate::{Database, StorageError};

/// Fila durável do Model Router em SQLite.
#[derive(Clone)]
pub struct SqliteRouterJobQueue {
    db: Database,
    /// Relógio injetável (epoch ms). Default: `Utc::now().timestamp_millis()`.
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl SqliteRouterJobQueue {
    pub fn new(db: Database) -> Self {
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| Utc::now().timestamp_millis());
        Self { db, clock }
    }

    /// Relógio injetável (testes determinísticos de lease).
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    fn now_ms(&self) -> i64 {
        (self.clock)()
    }

    /// Lê um job pelo `id` (diagnóstico, CLI e testes).
    pub async fn get(&self, id: Uuid) -> Result<Option<RouterJob>, QueueError> {
        let id_text = id.to_string();
        self.db
            .read(move |c| {
                let mut stmt = c.prepare_cached(&format!(
                    "SELECT {JOB_COLUMNS} FROM router_jobs WHERE id = ?1"
                ))?;
                let mut rows = stmt.query_map(params![id_text], row_to_job)?;
                rows.next().transpose().map_err(StorageError::from)
            })
            .await
            .map_err(backend)
    }
}

const JOB_COLUMNS: &str = "id, domain, idempotency_key, privacy_profile, payload_ref_json, status,
    attempts, max_attempts, next_attempt_at_ms, lease_until_ms, last_error_msg";

fn backend(err: StorageError) -> QueueError {
    QueueError::Backend(err.to_string())
}

fn domain_str(domain: RouteDomain) -> &'static str {
    match domain {
        RouteDomain::Stt => "stt",
        RouteDomain::Llm => "llm",
        RouteDomain::Tts => "tts",
    }
}

fn domain_from(s: &str) -> Option<RouteDomain> {
    match s {
        "stt" => Some(RouteDomain::Stt),
        "llm" => Some(RouteDomain::Llm),
        "tts" => Some(RouteDomain::Tts),
        _ => None,
    }
}

fn privacy_str(profile: PrivacyProfile) -> &'static str {
    match profile {
        PrivacyProfile::AirGappedLocalOnly => "air_gapped_local_only",
        PrivacyProfile::HybridWithLocalFallback => "hybrid_with_local_fallback",
    }
}

fn privacy_from(s: &str) -> Option<PrivacyProfile> {
    match s {
        "air_gapped_local_only" => Some(PrivacyProfile::AirGappedLocalOnly),
        "hybrid_with_local_fallback" => Some(PrivacyProfile::HybridWithLocalFallback),
        _ => None,
    }
}

fn status_str(status: RouterJobStatus) -> &'static str {
    match status {
        RouterJobStatus::Pending => "pending",
        RouterJobStatus::InProgress => "in_progress",
        RouterJobStatus::RetryScheduled => "retry_scheduled",
        RouterJobStatus::Completed => "completed",
        RouterJobStatus::DeadLetter => "dead_letter",
    }
}

fn status_from(s: &str) -> Option<RouterJobStatus> {
    match s {
        "pending" => Some(RouterJobStatus::Pending),
        "in_progress" => Some(RouterJobStatus::InProgress),
        "retry_scheduled" => Some(RouterJobStatus::RetryScheduled),
        "completed" => Some(RouterJobStatus::Completed),
        "dead_letter" => Some(RouterJobStatus::DeadLetter),
        _ => None,
    }
}

/// Converte uma linha (colunas de [`JOB_COLUMNS`]) em `RouterJob`.
fn row_to_job(r: &rusqlite::Row<'_>) -> Result<RouterJob, rusqlite::Error> {
    fn corrompido(coluna: &str, valor: &str) -> rusqlite::Error {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            Box::new(StorageError::Database(format!(
                "router_jobs.{coluna} inválido: {valor}"
            ))),
        )
    }

    let id: String = r.get(0)?;
    let domain: String = r.get(1)?;
    let privacy: String = r.get(3)?;
    let status: String = r.get(5)?;
    Ok(RouterJob {
        id: Uuid::parse_str(&id).map_err(|_| corrompido("id", &id))?,
        domain: domain_from(&domain).ok_or_else(|| corrompido("domain", &domain))?,
        idempotency_key: r.get(2)?,
        privacy_profile: privacy_from(&privacy)
            .ok_or_else(|| corrompido("privacy_profile", &privacy))?,
        payload_ref_json: r.get(4)?,
        status: status_from(&status).ok_or_else(|| corrompido("status", &status))?,
        attempts: r.get(6)?,
        max_attempts: r.get(7)?,
        next_attempt_at_ms: r.get(8)?,
        lease_until_ms: r.get(9)?,
        last_error: r.get(10)?,
    })
}

#[async_trait]
impl DurableJobQueue for SqliteRouterJobQueue {
    async fn enqueue(&self, job: RouterJob) -> Result<(), QueueError> {
        let now = self.now_ms();
        self.db
            .write(move |c| {
                // Idempotente por `idempotency_key` (UNIQUE): o segundo enqueue não duplica.
                c.execute(
                    "INSERT INTO router_jobs (
                        id, domain, session_id, idempotency_key, privacy_profile, payload_ref_json,
                        status, attempts, max_attempts, next_attempt_at_ms, lease_until_ms,
                        last_error_msg, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)
                     ON CONFLICT(idempotency_key) DO NOTHING",
                    params![
                        job.id.to_string(),
                        domain_str(job.domain),
                        job.idempotency_key,
                        privacy_str(job.privacy_profile),
                        job.payload_ref_json,
                        status_str(job.status),
                        job.attempts,
                        job.max_attempts,
                        job.next_attempt_at_ms,
                        job.lease_until_ms,
                        job.last_error,
                        now
                    ],
                )?;
                Ok(())
            })
            .await
            .map_err(backend)
    }

    async fn claim_due_jobs(
        &self,
        domain: RouteDomain,
        limit: usize,
        lease_until_ms: i64,
    ) -> Result<Vec<RouterJob>, QueueError> {
        let now = self.now_ms();
        let limit = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
        let mut jobs = self
            .db
            .write(move |c| {
                let tx = c.transaction()?;
                // Job envenenado: lease vencido com as tentativas esgotadas não é reentregue,
                // vai para `dead_letter` (senão travaria/derrubaria o worker para sempre).
                tx.execute(
                    "UPDATE router_jobs
                     SET status = 'dead_letter', last_error_msg = 'lease expirado',
                         lease_until_ms = NULL, updated_at_ms = ?1
                     WHERE domain = ?2 AND status = 'in_progress'
                       AND (lease_until_ms IS NULL OR lease_until_ms <= ?1)
                       AND attempts >= max_attempts",
                    params![now, domain_str(domain)],
                )?;
                let jobs = {
                    // Um único `UPDATE ... WHERE id IN (SELECT ...)` dentro do ator escritor:
                    // seleção e posse acontecem juntas, sem janela para um segundo claim.
                    let mut stmt = tx.prepare_cached(&format!(
                        "UPDATE router_jobs
                         SET status = 'in_progress', lease_until_ms = ?1,
                             attempts = attempts + 1, updated_at_ms = ?2
                         WHERE id IN (
                             SELECT id FROM router_jobs
                             WHERE domain = ?3
                               AND (
                                   (status IN ('pending', 'retry_scheduled')
                                       AND next_attempt_at_ms <= ?1)
                                OR (status = 'in_progress'
                                       AND (lease_until_ms IS NULL OR lease_until_ms <= ?2))
                               )
                             ORDER BY next_attempt_at_ms ASC, created_at_ms ASC, id ASC
                             LIMIT ?4
                         )
                         RETURNING {JOB_COLUMNS}"
                    ))?;
                    let rows = stmt.query_map(
                        params![lease_until_ms, now, domain_str(domain), limit],
                        row_to_job,
                    )?;
                    rows.collect::<Result<Vec<_>, _>>()?
                };
                tx.commit()?;
                Ok(jobs)
            })
            .await
            .map_err(backend)?;
        // `RETURNING` não garante a ordem do `ORDER BY`; o contrato entrega do mais antigo ao mais novo.
        jobs.sort_by_key(|j| j.next_attempt_at_ms);
        Ok(jobs)
    }

    async fn mark_completed(&self, job_id: Uuid) -> Result<(), QueueError> {
        let now = self.now_ms();
        self.db
            .write(move |c| {
                // Como no `InMemoryJobQueue`: id desconhecido é no-op, não erro.
                c.execute(
                    "UPDATE router_jobs
                     SET status = 'completed', lease_until_ms = NULL, updated_at_ms = ?2
                     WHERE id = ?1",
                    params![job_id.to_string(), now],
                )?;
                Ok(())
            })
            .await
            .map_err(backend)
    }

    async fn schedule_retry(
        &self,
        job_id: Uuid,
        next_attempt_at_ms: i64,
        error_summary: &str,
    ) -> Result<(), QueueError> {
        let now = self.now_ms();
        let error_summary = error_summary.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE router_jobs
                     SET status = 'retry_scheduled', next_attempt_at_ms = ?2, last_error_msg = ?3,
                         lease_until_ms = NULL, updated_at_ms = ?4
                     WHERE id = ?1",
                    params![job_id.to_string(), next_attempt_at_ms, error_summary, now],
                )?;
                Ok(())
            })
            .await
            .map_err(backend)
    }

    async fn mark_dead_letter(&self, job_id: Uuid, error_summary: &str) -> Result<(), QueueError> {
        let now = self.now_ms();
        let error_summary = error_summary.to_string();
        self.db
            .write(move |c| {
                c.execute(
                    "UPDATE router_jobs
                     SET status = 'dead_letter', last_error_msg = ?2,
                         lease_until_ms = NULL, updated_at_ms = ?3
                     WHERE id = ?1",
                    params![job_id.to_string(), error_summary, now],
                )?;
                Ok(())
            })
            .await
            .map_err(backend)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    use kage_core_router::InMemoryJobQueue;

    use super::*;

    fn job(chave: &str, domain: RouteDomain, next_attempt_at_ms: i64) -> RouterJob {
        RouterJob {
            id: Uuid::new_v4(),
            domain,
            idempotency_key: chave.into(),
            privacy_profile: PrivacyProfile::HybridWithLocalFallback,
            payload_ref_json: r#"{"audio":"a.flac"}"#.into(),
            status: RouterJobStatus::Pending,
            attempts: 0,
            max_attempts: 5,
            next_attempt_at_ms,
            lease_until_ms: None,
            last_error: None,
        }
    }

    fn banco(root: &Path) -> Database {
        Database::open(&root.join("_system/index.sqlite"), 1).unwrap()
    }

    /// Relógio fixo em 0 ms: os leases dos testes de contrato (todos > 0) nunca expiram.
    fn fila(db: Database) -> SqliteRouterJobQueue {
        SqliteRouterJobQueue::new(db).with_clock(Arc::new(|| 0))
    }

    // ---- Contrato compartilhado: a mesma bateria roda contra as duas implementações ----

    async fn contrato_idempotencia_e_posse_unica(q: &dyn DurableJobQueue) {
        let original = job("k1", RouteDomain::Llm, 100);
        let id = original.id;
        q.enqueue(original).await.unwrap();
        q.enqueue(job("k1", RouteDomain::Llm, 100)).await.unwrap();

        let claimed = q.claim_due_jobs(RouteDomain::Llm, 10, 2_000).await.unwrap();
        assert_eq!(claimed.len(), 1, "a mesma idempotency_key não duplica");
        assert_eq!(claimed[0].id, id);
        assert_eq!(claimed[0].status, RouterJobStatus::InProgress);
        assert_eq!(claimed[0].attempts, 1);
        assert_eq!(claimed[0].lease_until_ms, Some(2_000));
        assert_eq!(claimed[0].payload_ref_json, r#"{"audio":"a.flac"}"#);

        let de_novo = q.claim_due_jobs(RouteDomain::Llm, 10, 2_000).await.unwrap();
        assert!(
            de_novo.is_empty(),
            "job em andamento não é entregue duas vezes"
        );
    }

    async fn contrato_dominio_e_vencimento(q: &dyn DurableJobQueue) {
        q.enqueue(job("stt", RouteDomain::Stt, 100)).await.unwrap();
        q.enqueue(job("futuro", RouteDomain::Llm, 5_000))
            .await
            .unwrap();

        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 10, 1_000)
                .await
                .unwrap()
                .is_empty(),
            "job do futuro e job de outro domínio não saem"
        );
        let no_prazo = q.claim_due_jobs(RouteDomain::Llm, 10, 5_000).await.unwrap();
        assert_eq!(no_prazo.len(), 1);
        assert_eq!(no_prazo[0].idempotency_key, "futuro");

        let stt = q.claim_due_jobs(RouteDomain::Stt, 10, 1_000).await.unwrap();
        assert_eq!(stt.len(), 1);
        assert_eq!(stt[0].idempotency_key, "stt");
    }

    async fn contrato_ordem_e_limite(q: &dyn DurableJobQueue) {
        for (chave, quando) in [("c", 300), ("a", 100), ("b", 200)] {
            q.enqueue(job(chave, RouteDomain::Tts, quando))
                .await
                .unwrap();
        }
        let primeiros = q.claim_due_jobs(RouteDomain::Tts, 2, 1_000).await.unwrap();
        let chaves: Vec<_> = primeiros
            .iter()
            .map(|j| j.idempotency_key.as_str())
            .collect();
        assert_eq!(
            chaves,
            ["a", "b"],
            "mais antigo primeiro e respeitando o limite"
        );
        let resto = q.claim_due_jobs(RouteDomain::Tts, 2, 1_000).await.unwrap();
        assert_eq!(resto.len(), 1);
        assert_eq!(resto[0].idempotency_key, "c");
    }

    async fn contrato_concluir(q: &dyn DurableJobQueue) {
        let j = job("done", RouteDomain::Llm, 0);
        let id = j.id;
        q.enqueue(j).await.unwrap();
        assert_eq!(
            q.claim_due_jobs(RouteDomain::Llm, 1, 1_000)
                .await
                .unwrap()
                .len(),
            1
        );
        q.mark_completed(id).await.unwrap();
        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 10, i64::MAX)
                .await
                .unwrap()
                .is_empty(),
            "job concluído nunca volta"
        );
    }

    async fn contrato_retry_e_dead_letter(q: &dyn DurableJobQueue) {
        let j = job("retry", RouteDomain::Llm, 0);
        let id = j.id;
        q.enqueue(j).await.unwrap();
        assert_eq!(
            q.claim_due_jobs(RouteDomain::Llm, 1, 1_000)
                .await
                .unwrap()
                .len(),
            1
        );

        q.schedule_retry(id, 9_000, "429 transiente").await.unwrap();
        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 1, 8_999)
                .await
                .unwrap()
                .is_empty(),
            "retry só vence no prazo"
        );
        let de_novo = q.claim_due_jobs(RouteDomain::Llm, 1, 9_000).await.unwrap();
        assert_eq!(de_novo.len(), 1);
        assert_eq!(de_novo[0].attempts, 2);
        assert_eq!(de_novo[0].last_error.as_deref(), Some("429 transiente"));

        q.mark_dead_letter(id, "exaustão").await.unwrap();
        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 10, i64::MAX)
                .await
                .unwrap()
                .is_empty(),
            "dead letter nunca volta"
        );
    }

    #[tokio::test]
    async fn contrato_compartilhado_in_memory() {
        // Cada cenário começa de uma fila vazia.
        contrato_idempotencia_e_posse_unica(&InMemoryJobQueue::new()).await;
        contrato_dominio_e_vencimento(&InMemoryJobQueue::new()).await;
        contrato_ordem_e_limite(&InMemoryJobQueue::new()).await;
        contrato_concluir(&InMemoryJobQueue::new()).await;
        contrato_retry_e_dead_letter(&InMemoryJobQueue::new()).await;
    }

    #[tokio::test]
    async fn contrato_compartilhado_sqlite() {
        let root = tempfile::tempdir().unwrap();
        let contador = AtomicUsize::new(0);
        // Um arquivo de banco novo por cenário.
        let nova = || {
            let n = contador.fetch_add(1, Ordering::SeqCst);
            fila(banco(&root.path().join(format!("db{n}"))))
        };
        contrato_idempotencia_e_posse_unica(&nova()).await;
        contrato_dominio_e_vencimento(&nova()).await;
        contrato_ordem_e_limite(&nova()).await;
        contrato_concluir(&nova()).await;
        contrato_retry_e_dead_letter(&nova()).await;
    }

    // ---- Específicos do SQLite ----

    #[tokio::test]
    async fn job_enfileirado_sobrevive_a_reabrir_o_banco() {
        let root = tempfile::tempdir().unwrap();
        let j = RouterJob {
            privacy_profile: PrivacyProfile::AirGappedLocalOnly,
            ..job("persistente", RouteDomain::Stt, 42)
        };
        let id = j.id;
        {
            let q = fila(banco(root.path()));
            q.enqueue(j).await.unwrap();
        }

        let q = fila(banco(root.path()));
        let lido = q.get(id).await.unwrap().expect("job persistido");
        assert_eq!(lido.idempotency_key, "persistente");
        assert_eq!(lido.privacy_profile, PrivacyProfile::AirGappedLocalOnly);
        assert_eq!(lido.status, RouterJobStatus::Pending);

        let claimed = q.claim_due_jobs(RouteDomain::Stt, 10, 1_000).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, id);
    }

    #[tokio::test]
    async fn lease_vencido_volta_a_ser_reivindicavel() {
        let root = tempfile::tempdir().unwrap();
        let agora = Arc::new(AtomicI64::new(1_000));
        let relogio = Arc::clone(&agora);
        let q = SqliteRouterJobQueue::new(banco(root.path()))
            .with_clock(Arc::new(move || relogio.load(Ordering::SeqCst)));
        q.enqueue(job("travado", RouteDomain::Llm, 0))
            .await
            .unwrap();

        // Worker A reivindica com lease até 61.000 e "morre".
        let a = q.claim_due_jobs(RouteDomain::Llm, 1, 61_000).await.unwrap();
        assert_eq!(a.len(), 1);

        // Lease ainda vigente (relógio 1.000 < 61.000): nenhum outro worker o recebe.
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, 121_000)
            .await
            .unwrap()
            .is_empty());
        agora.store(60_999, Ordering::SeqCst);
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, 121_000)
            .await
            .unwrap()
            .is_empty());

        // Lease vencido (relógio >= 61.000): o job é reivindicável por outro worker.
        agora.store(61_000, Ordering::SeqCst);
        let b = q
            .claim_due_jobs(RouteDomain::Llm, 1, 121_000)
            .await
            .unwrap();
        assert_eq!(b.len(), 1, "lease vencido libera o job");
        assert_eq!(b[0].id, a[0].id);
        assert_eq!(b[0].attempts, 2, "cada posse conta como uma tentativa");
        assert_eq!(b[0].lease_until_ms, Some(121_000));
    }

    #[tokio::test]
    async fn lease_vencido_com_tentativas_esgotadas_vai_para_dead_letter() {
        let root = tempfile::tempdir().unwrap();
        let agora = Arc::new(AtomicI64::new(1_000));
        let relogio = Arc::clone(&agora);
        let q = SqliteRouterJobQueue::new(banco(root.path()))
            .with_clock(Arc::new(move || relogio.load(Ordering::SeqCst)));
        let envenenado = RouterJob {
            max_attempts: 2,
            ..job("veneno", RouteDomain::Llm, 0)
        };
        let id = envenenado.id;
        q.enqueue(envenenado).await.unwrap();

        // Duas posses (attempts 1 e 2) que "morrem" sem concluir; cada lease vence em seguida.
        for esperado in 1..=2 {
            let lote = q
                .claim_due_jobs(RouteDomain::Llm, 1, 1_000_000)
                .await
                .unwrap();
            assert_eq!(lote.len(), 1, "posse {esperado} ainda é permitida");
            assert_eq!(lote[0].attempts, esperado);
            agora.store(2_000_000 * i64::from(esperado), Ordering::SeqCst);
        }

        // Lease vencido e attempts == max_attempts: não é reentregue, vai para dead_letter.
        let lote = q
            .claim_due_jobs(RouteDomain::Llm, 1, 9_000_000)
            .await
            .unwrap();
        assert!(lote.is_empty(), "job envenenado não é reentregue");
        let lido = q.get(id).await.unwrap().unwrap();
        assert_eq!(lido.status, RouterJobStatus::DeadLetter);
        assert_eq!(lido.last_error.as_deref(), Some("lease expirado"));
        assert_eq!(lido.lease_until_ms, None);

        // E continua fora da fila nas próximas chamadas.
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, i64::MAX)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn lease_vigente_com_tentativas_esgotadas_nao_vai_para_dead_letter() {
        let root = tempfile::tempdir().unwrap();
        let q = SqliteRouterJobQueue::new(banco(root.path())).with_clock(Arc::new(|| 1_000));
        let ultimo = RouterJob {
            max_attempts: 1,
            ..job("ultima", RouteDomain::Llm, 0)
        };
        let id = ultimo.id;
        q.enqueue(ultimo).await.unwrap();
        assert_eq!(
            q.claim_due_jobs(RouteDomain::Llm, 1, 61_000)
                .await
                .unwrap()
                .len(),
            1
        );

        // Lease ainda vigente (relógio 1.000 < 61.000): o job está em andamento, não morto.
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, 61_000)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            q.get(id).await.unwrap().unwrap().status,
            RouterJobStatus::InProgress
        );
    }

    const TOTAL: usize = 40;

    /// Dispara `claimers` tarefas que reivindicam em lotes até esvaziar; devolve todos os ids.
    async fn drenar(filas: Vec<SqliteRouterJobQueue>, claimers: usize) -> Vec<Uuid> {
        let mut tarefas = Vec::new();
        for n in 0..claimers {
            let q = filas[n % filas.len()].clone();
            tarefas.push(tokio::spawn(async move {
                let mut meus = Vec::new();
                loop {
                    let lote = q.claim_due_jobs(RouteDomain::Llm, 3, 61_000).await.unwrap();
                    if lote.is_empty() {
                        break;
                    }
                    meus.extend(lote.into_iter().map(|j| j.id));
                }
                meus
            }));
        }
        let mut todos = Vec::new();
        for t in tarefas {
            todos.extend(t.await.unwrap());
        }
        todos
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn claims_concorrentes_nunca_devolvem_o_mesmo_job() {
        let root = tempfile::tempdir().unwrap();
        let q = fila(banco(root.path()));
        for n in 0..TOTAL {
            q.enqueue(job(&format!("k{n}"), RouteDomain::Llm, 0))
                .await
                .unwrap();
        }

        let ids = drenar(vec![q], 8).await;
        let unicos: HashSet<_> = ids.iter().collect();
        assert_eq!(ids.len(), TOTAL, "todos os jobs foram entregues");
        assert_eq!(unicos.len(), TOTAL, "nenhum job foi entregue duas vezes");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn dois_handles_do_mesmo_arquivo_tambem_nao_duplicam() {
        // Dois `Database` (dois escritores) sobre o mesmo arquivo, como dois processos:
        // a atomicidade vem do SQLite (um único UPDATE), não só do ator em memória.
        let root = tempfile::tempdir().unwrap();
        let q1 = fila(banco(root.path()));
        let q2 = fila(banco(root.path()));
        for n in 0..TOTAL {
            q1.enqueue(job(&format!("k{n}"), RouteDomain::Llm, 0))
                .await
                .unwrap();
        }

        let ids = drenar(vec![q1, q2], 8).await;
        let unicos: HashSet<_> = ids.iter().collect();
        assert_eq!(ids.len(), TOTAL);
        assert_eq!(unicos.len(), TOTAL);
    }
}
