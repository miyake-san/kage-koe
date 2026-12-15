//! `SqliteRouterJobQueue`: implementação durável de [`kage_core_router::DurableJobQueue`] sobre a
//! tabela `router_jobs` (migração `core_storage` v2; RFC 07 §3.3).
//!
//! O contrato (documentado em `kage_core_router::queue`) é o mesmo do `InMemoryJobQueue` de
//! referência: uma bateria de testes compartilhada roda contra as duas implementações. Tudo passa
//! pelo ator escritor único de [`Database`], e cada operação é um único `UPDATE` (ou uma transação),
//! então um `claim` é atômico: duas chamadas concorrentes nunca devolvem o mesmo job, nem com dois
//! processos no mesmo arquivo.
//!
//! - **Vencimento × lease.** `claim_due_jobs(domain, limit, now_ms, lease_until_ms)`: `now_ms` decide
//!   o que venceu (`next_attempt_at_ms <= now_ms`, ou lease `in_progress` com
//!   `lease_until_ms <= now_ms`); `lease_until_ms` é só o prazo da nova posse.
//! - **Janela e teto de tentativas.** A janela de um `claim` são os `limit` primeiros vencidos
//!   (`ORDER BY next_attempt_at_ms, created_at_ms, id`); `limit = 0` não faz nada. Um job da janela
//!   sem tentativas restantes (`attempts >= max_attempts`) seria reentregue agora: vai para
//!   `dead_letter` (`'lease expirado'` ou `'tentativas esgotadas'`) em vez de sair, e a vaga dele
//!   vai para o próximo vencido com tentativas. Fora da janela ninguém mexe no job. O padrão de
//!   `max_attempts` é [`kage_core_router::DEFAULT_MAX_ATTEMPTS`] (12), igual ao `DEFAULT` da coluna.
//! - **Idempotência.** `enqueue` com `idempotency_key` ou `id` já existentes é no-op.
//! - **Fencing.** `mark_completed`, `schedule_retry` e `mark_dead_letter` só alteram a linha se ela
//!   ainda está `in_progress` com o mesmo `attempts` e `lease_until_ms` da posse
//!   ([`JobLease`]); senão devolvem `QueueError::LeaseLost`. Sem coluna nova e sem migração.
//!
//! O relógio injetável ([`SqliteRouterJobQueue::with_clock`]) só preenche `created_at_ms` e
//! `updated_at_ms`; o "agora" das regras de vencimento é o `now_ms` do chamador.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use kage_core_router::{
    DurableJobQueue, JobLease, PrivacyProfile, QueueError, RouteDomain, RouterJob, RouterJobStatus,
};
use rusqlite::params;
use uuid::Uuid;

use crate::{Database, StorageError};

/// Fila durável do Model Router em SQLite.
#[derive(Clone)]
pub struct SqliteRouterJobQueue {
    db: Database,
    /// Relógio injetável (epoch ms) para `created_at_ms`/`updated_at_ms`.
    /// Default: `Utc::now().timestamp_millis()`.
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl SqliteRouterJobQueue {
    pub fn new(db: Database) -> Self {
        let clock: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| Utc::now().timestamp_millis());
        Self { db, clock }
    }

    /// Relógio injetável dos carimbos `created_at_ms`/`updated_at_ms` (testes determinísticos).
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

    /// Aplica `UPDATE router_jobs SET {set_clause} WHERE <posse>`; zero linhas = `LeaseLost`.
    ///
    /// `set_clause` usa `?1` = `updated_at_ms` e, a partir de `?5`, os `extra` (`?2`–`?4` são a
    /// posse: id, attempts e lease_until_ms).
    async fn update_owned(
        &self,
        lease: &JobLease,
        set_clause: &'static str,
        extra: Vec<rusqlite::types::Value>,
    ) -> Result<(), QueueError> {
        let now = self.now_ms();
        let lease = *lease;
        let changed = self
            .db
            .write(move |c| {
                let sql = format!(
                    "UPDATE router_jobs SET {set_clause}
                     WHERE id = ?2 AND status = 'in_progress' AND attempts = ?3
                       AND lease_until_ms = ?4"
                );
                let mut values: Vec<rusqlite::types::Value> = vec![
                    now.into(),
                    lease.job_id.to_string().into(),
                    i64::from(lease.attempt).into(),
                    lease.lease_until_ms.into(),
                ];
                values.extend(extra);
                Ok(c.execute(&sql, rusqlite::params_from_iter(values))?)
            })
            .await
            .map_err(backend)?;
        if changed == 0 {
            return Err(QueueError::LeaseLost {
                job_id: lease.job_id,
            });
        }
        Ok(())
    }
}

const JOB_COLUMNS: &str = "id, domain, idempotency_key, privacy_profile, payload_ref_json, status,
    attempts, max_attempts, next_attempt_at_ms, lease_until_ms, last_error_msg";

/// Vencidos do domínio em `now_ms` (`?1` = now_ms, `?2` = domínio).
const DUE_WHERE: &str = "domain = ?2 AND (
        (status IN ('pending', 'retry_scheduled') AND next_attempt_at_ms <= ?1)
     OR (status = 'in_progress' AND (lease_until_ms IS NULL OR lease_until_ms <= ?1)))";

/// Ordem da janela do contrato.
const DUE_ORDER: &str = "ORDER BY next_attempt_at_ms ASC, created_at_ms ASC, id ASC";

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
                // Idempotente por `idempotency_key` (UNIQUE) e por `id` (PK): o segundo enqueue é
                // no-op, como no `InMemoryJobQueue` (`ON CONFLICT` sem alvo cobre as duas).
                c.execute(
                    "INSERT INTO router_jobs (
                        id, domain, session_id, idempotency_key, privacy_profile, payload_ref_json,
                        status, attempts, max_attempts, next_attempt_at_ms, lease_until_ms,
                        last_error_msg, created_at_ms, updated_at_ms)
                     VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)
                     ON CONFLICT DO NOTHING",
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
        now_ms: i64,
        lease_until_ms: i64,
    ) -> Result<Vec<RouterJob>, QueueError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let stamp = self.now_ms();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut jobs = self
            .db
            .write(move |c| {
                let tx = c.transaction()?;
                // Janela: os `limit` primeiros vencidos (mesma ordem do contrato). Quem nela não tem
                // tentativas restantes seria reentregue agora: vai para `dead_letter` em vez de
                // sair (senão um job envenenado travaria o worker para sempre). Fora da janela,
                // ninguém mexe no job: o dono de uma última posse vencida ainda pode concluí-la.
                tx.execute(
                    &format!(
                        "UPDATE router_jobs
                         SET status = 'dead_letter',
                             last_error_msg = CASE status WHEN 'in_progress' THEN 'lease expirado'
                                                          ELSE 'tentativas esgotadas' END,
                             lease_until_ms = NULL, updated_at_ms = ?4
                         WHERE attempts >= max_attempts AND id IN (
                             SELECT id FROM router_jobs WHERE {DUE_WHERE} {DUE_ORDER} LIMIT ?3
                         )"
                    ),
                    params![now_ms, domain_str(domain), limit, stamp],
                )?;
                let jobs = {
                    // Um único `UPDATE ... WHERE id IN (SELECT ...)` dentro do ator escritor:
                    // seleção e posse acontecem juntas, sem janela para um segundo claim.
                    let mut stmt = tx.prepare_cached(&format!(
                        "UPDATE router_jobs
                         SET status = 'in_progress', lease_until_ms = ?5,
                             attempts = attempts + 1, updated_at_ms = ?4
                         WHERE id IN (
                             SELECT id FROM router_jobs
                             WHERE {DUE_WHERE} AND attempts < max_attempts
                             {DUE_ORDER} LIMIT ?3
                         )
                         RETURNING {JOB_COLUMNS}, created_at_ms"
                    ))?;
                    let rows = stmt.query_map(
                        params![now_ms, domain_str(domain), limit, stamp, lease_until_ms],
                        |r| Ok((row_to_job(r)?, r.get::<_, i64>(11)?)),
                    )?;
                    rows.collect::<Result<Vec<_>, _>>()?
                };
                tx.commit()?;
                Ok(jobs)
            })
            .await
            .map_err(backend)?;
        // `RETURNING` não garante a ordem do `ORDER BY`: reordena com a mesma chave
        // (`next_attempt_at_ms`, `created_at_ms`, `id`; a ordem de `Uuid` é a mesma do TEXT).
        jobs.sort_by_key(|(j, created)| (j.next_attempt_at_ms, *created, j.id));
        Ok(jobs.into_iter().map(|(j, _)| j).collect())
    }

    async fn mark_completed(&self, lease: &JobLease) -> Result<(), QueueError> {
        self.update_owned(
            lease,
            "status = 'completed', lease_until_ms = NULL, updated_at_ms = ?1",
            Vec::new(),
        )
        .await
    }

    async fn schedule_retry(
        &self,
        lease: &JobLease,
        next_attempt_at_ms: i64,
        error_summary: &str,
    ) -> Result<(), QueueError> {
        self.update_owned(
            lease,
            "status = 'retry_scheduled', next_attempt_at_ms = ?5, last_error_msg = ?6,
             lease_until_ms = NULL, updated_at_ms = ?1",
            vec![next_attempt_at_ms.into(), error_summary.to_string().into()],
        )
        .await
    }

    async fn mark_dead_letter(
        &self,
        lease: &JobLease,
        error_summary: &str,
    ) -> Result<(), QueueError> {
        self.update_owned(
            lease,
            "status = 'dead_letter', last_error_msg = ?5, lease_until_ms = NULL,
             updated_at_ms = ?1",
            vec![error_summary.to_string().into()],
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use kage_core_router::{InMemoryJobQueue, DEFAULT_MAX_ATTEMPTS};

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

    /// Relógio fixo em 0 ms (só os carimbos `created_at_ms`/`updated_at_ms` dependem dele).
    fn fila(db: Database) -> SqliteRouterJobQueue {
        SqliteRouterJobQueue::new(db).with_clock(Arc::new(|| 0))
    }

    fn posse(j: &RouterJob) -> JobLease {
        j.lease().expect("job reivindicado tem posse")
    }

    fn lease_lost(r: Result<(), QueueError>, id: Uuid) -> bool {
        matches!(r, Err(QueueError::LeaseLost { job_id }) if job_id == id)
    }

    /// A fila mais uma leitura de inspeção, para o contrato conferir o estado da linha nas duas
    /// implementações (a trait `DurableJobQueue` não tem `get`).
    #[async_trait]
    trait FilaTestavel: DurableJobQueue {
        async fn ler(&self, id: Uuid) -> RouterJob;
    }

    #[async_trait]
    impl FilaTestavel for InMemoryJobQueue {
        async fn ler(&self, id: Uuid) -> RouterJob {
            self.get(id).expect("job existe")
        }
    }

    #[async_trait]
    impl FilaTestavel for SqliteRouterJobQueue {
        async fn ler(&self, id: Uuid) -> RouterJob {
            self.get(id).await.unwrap().expect("job existe")
        }
    }

    // ---- Contrato compartilhado: a mesma bateria roda contra as duas implementações ----

    async fn contrato_idempotencia_e_posse_unica(q: &dyn FilaTestavel) {
        let original = job("k1", RouteDomain::Llm, 100);
        let id = original.id;
        q.enqueue(original).await.unwrap();
        q.enqueue(job("k1", RouteDomain::Llm, 100)).await.unwrap();

        let claimed = q
            .claim_due_jobs(RouteDomain::Llm, 10, 1_000, 2_000)
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1, "a mesma idempotency_key não duplica");
        assert_eq!(claimed[0].id, id);
        assert_eq!(claimed[0].status, RouterJobStatus::InProgress);
        assert_eq!(claimed[0].attempts, 1);
        assert_eq!(claimed[0].lease_until_ms, Some(2_000));
        assert_eq!(claimed[0].payload_ref_json, r#"{"audio":"a.flac"}"#);
        assert_eq!(
            claimed[0].lease(),
            Some(JobLease {
                job_id: id,
                attempt: 1,
                lease_until_ms: 2_000
            })
        );

        let de_novo = q
            .claim_due_jobs(RouteDomain::Llm, 10, 1_000, 2_000)
            .await
            .unwrap();
        assert!(
            de_novo.is_empty(),
            "job em andamento não é entregue duas vezes"
        );
    }

    async fn contrato_dominio_e_vencimento(q: &dyn FilaTestavel) {
        q.enqueue(job("stt", RouteDomain::Stt, 100)).await.unwrap();
        q.enqueue(job("futuro", RouteDomain::Llm, 5_000))
            .await
            .unwrap();

        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 10, 1_000, 61_000)
                .await
                .unwrap()
                .is_empty(),
            "job do futuro e job de outro domínio não saem"
        );
        let no_prazo = q
            .claim_due_jobs(RouteDomain::Llm, 10, 5_000, 65_000)
            .await
            .unwrap();
        assert_eq!(no_prazo.len(), 1);
        assert_eq!(no_prazo[0].idempotency_key, "futuro");

        let stt = q
            .claim_due_jobs(RouteDomain::Stt, 10, 1_000, 61_000)
            .await
            .unwrap();
        assert_eq!(stt.len(), 1);
        assert_eq!(stt[0].idempotency_key, "stt");
    }

    /// Critério 1 da T25: `now_ms` (vencimento) e `lease_until_ms` (prazo da posse) diferem.
    async fn contrato_vencimento_separado_do_lease(q: &dyn FilaTestavel) {
        q.enqueue(job("separado", RouteDomain::Llm, 5_000))
            .await
            .unwrap();

        // Ainda não venceu em now = 1.000, embora o lease pedido (10.000) passe de 5.000.
        // Com o contrato antigo (um só argumento), este claim entregaria o job.
        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 10, 1_000, 10_000)
                .await
                .unwrap()
                .is_empty(),
            "o prazo do lease não pode servir de limite de vencimento"
        );

        // Vence em now = 5.000; a posse vai até 65.000, não até `now`.
        let a = q
            .claim_due_jobs(RouteDomain::Llm, 10, 5_000, 65_000)
            .await
            .unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].lease_until_ms, Some(65_000));

        // Lease vigente (now < 65.000): ninguém mais recebe o job, qualquer que seja o prazo pedido.
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 10, 64_999, i64::MAX)
            .await
            .unwrap()
            .is_empty());

        // Lease vencido em now = 65.000: o job volta, com uma tentativa a mais e o prazo novo.
        let b = q
            .claim_due_jobs(RouteDomain::Llm, 10, 65_000, 125_000)
            .await
            .unwrap();
        assert_eq!(b.len(), 1, "lease vencido libera o job");
        assert_eq!(b[0].id, a[0].id);
        assert_eq!(b[0].attempts, 2, "cada posse conta como uma tentativa");
        assert_eq!(b[0].lease_until_ms, Some(125_000));
    }

    async fn contrato_ordem_e_limite(q: &dyn FilaTestavel) {
        for (chave, quando) in [("c", 300), ("a", 100), ("b", 200)] {
            q.enqueue(job(chave, RouteDomain::Tts, quando))
                .await
                .unwrap();
        }
        let primeiros = q
            .claim_due_jobs(RouteDomain::Tts, 2, 1_000, 61_000)
            .await
            .unwrap();
        let chaves: Vec<_> = primeiros
            .iter()
            .map(|j| j.idempotency_key.as_str())
            .collect();
        assert_eq!(
            chaves,
            ["a", "b"],
            "mais antigo primeiro e respeitando o limite"
        );
        let resto = q
            .claim_due_jobs(RouteDomain::Tts, 2, 1_000, 61_000)
            .await
            .unwrap();
        assert_eq!(resto.len(), 1);
        assert_eq!(resto[0].idempotency_key, "c");
    }

    async fn contrato_concluir(q: &dyn FilaTestavel) {
        let j = job("done", RouteDomain::Llm, 0);
        q.enqueue(j).await.unwrap();
        let lote = q
            .claim_due_jobs(RouteDomain::Llm, 1, 0, 1_000)
            .await
            .unwrap();
        assert_eq!(lote.len(), 1);
        q.mark_completed(&posse(&lote[0])).await.unwrap();
        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 10, i64::MAX, i64::MAX)
                .await
                .unwrap()
                .is_empty(),
            "job concluído nunca volta"
        );
    }

    async fn contrato_retry_e_dead_letter(q: &dyn FilaTestavel) {
        let j = job("retry", RouteDomain::Llm, 0);
        q.enqueue(j).await.unwrap();
        let lote = q
            .claim_due_jobs(RouteDomain::Llm, 1, 0, 1_000)
            .await
            .unwrap();
        assert_eq!(lote.len(), 1);

        q.schedule_retry(&posse(&lote[0]), 9_000, "429 transiente")
            .await
            .unwrap();
        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 1, 8_999, 20_000)
                .await
                .unwrap()
                .is_empty(),
            "retry só vence no prazo"
        );
        let de_novo = q
            .claim_due_jobs(RouteDomain::Llm, 1, 9_000, 20_000)
            .await
            .unwrap();
        assert_eq!(de_novo.len(), 1);
        assert_eq!(de_novo[0].attempts, 2);
        assert_eq!(de_novo[0].last_error.as_deref(), Some("429 transiente"));

        q.mark_dead_letter(&posse(&de_novo[0]), "exaustão")
            .await
            .unwrap();
        assert!(
            q.claim_due_jobs(RouteDomain::Llm, 10, i64::MAX, i64::MAX)
                .await
                .unwrap()
                .is_empty(),
            "dead letter nunca volta"
        );
    }

    /// Critério 2 da T25: o dono antigo, cujo lease venceu e foi reivindicado por outro, não
    /// altera o job em nenhuma das três operações.
    async fn contrato_fencing_de_posse(q: &dyn FilaTestavel) {
        let j = job("fencing", RouteDomain::Llm, 0);
        let id = j.id;
        q.enqueue(j).await.unwrap();

        // Dono A: lease até 1.000; "trava" e o lease vence.
        let a = q
            .claim_due_jobs(RouteDomain::Llm, 1, 0, 1_000)
            .await
            .unwrap();
        let posse_a = posse(&a[0]);
        // Dono B reivindica em now = 1.000.
        let b = q
            .claim_due_jobs(RouteDomain::Llm, 1, 1_000, 2_000)
            .await
            .unwrap();
        assert_eq!(b.len(), 1);
        let posse_b = posse(&b[0]);
        assert_ne!(posse_a, posse_b);

        // A acorda: as três operações são recusadas, com erro próprio.
        assert!(lease_lost(q.mark_completed(&posse_a).await, id));
        assert!(lease_lost(
            q.schedule_retry(&posse_a, 0, "dono antigo").await,
            id
        ));
        assert!(lease_lost(
            q.mark_dead_letter(&posse_a, "dono antigo").await,
            id
        ));

        // Nada mudou: B ainda detém o job (ninguém o recebe antes de 2.000) e consegue concluí-lo.
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, 1_999, 3_000)
            .await
            .unwrap()
            .is_empty());
        q.mark_completed(&posse_b).await.unwrap();

        // Depois de concluído, nem B pode mexer de novo (o job saiu de in_progress).
        assert!(lease_lost(q.mark_completed(&posse_b).await, id));
        assert!(lease_lost(q.schedule_retry(&posse_b, 0, "x").await, id));
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 10, i64::MAX, i64::MAX)
            .await
            .unwrap()
            .is_empty());
    }

    /// Lease vencido que nenhum `claim` alcançou ainda vale, inclusive a **última** posse: um
    /// `claim` no mesmo domínio, com o job fora da janela, não o manda para dead letter.
    /// Sequência: última posse vence → claim no domínio → `mark_completed` do dono legítimo.
    async fn contrato_lease_vencido_sem_novo_dono_ainda_conclui(q: &dyn FilaTestavel) {
        // Duas posses que vencem em 10: uma é a última (max_attempts = 1), outra tem folga.
        let ultima = RouterJob {
            max_attempts: 1,
            ..job("ultima", RouteDomain::Llm, 5)
        };
        let folga = job("folga", RouteDomain::Llm, 5);
        let (id_ultima, id_folga) = (ultima.id, folga.id);
        q.enqueue(ultima).await.unwrap();
        q.enqueue(folga).await.unwrap();
        let lote = q.claim_due_jobs(RouteDomain::Llm, 10, 5, 10).await.unwrap();
        assert_eq!(lote.len(), 2);
        let posses: Vec<JobLease> = lote.iter().map(posse).collect();

        // Outro job, mais antigo (vence em 0), ocupa a janela de um claim com limit = 1 em now = 20:
        // os dois leases vencidos ficam fora dela e ninguém mexe neles.
        let outro = job("outro", RouteDomain::Llm, 0);
        let id_outro = outro.id;
        q.enqueue(outro).await.unwrap();
        let janela = q
            .claim_due_jobs(RouteDomain::Llm, 1, 20, 1_000)
            .await
            .unwrap();
        assert_eq!(janela.len(), 1);
        assert_eq!(janela[0].id, id_outro);
        assert_eq!(q.ler(id_ultima).await.status, RouterJobStatus::InProgress);

        // Os donos legítimos concluem, mesmo com os leases vencidos.
        for p in &posses {
            q.mark_completed(p).await.unwrap();
        }
        assert_eq!(q.ler(id_ultima).await.status, RouterJobStatus::Completed);
        assert_eq!(q.ler(id_folga).await.status, RouterJobStatus::Completed);
    }

    /// Critério 4 da T25: `attempts` nunca passa de `max_attempts`.
    async fn contrato_teto_de_tentativas(q: &dyn FilaTestavel) {
        // Lease vencido duas vezes com max_attempts = 2: a terceira posse não acontece.
        let veneno = RouterJob {
            max_attempts: 2,
            ..job("veneno", RouteDomain::Llm, 0)
        };
        let id_veneno = veneno.id;
        q.enqueue(veneno).await.unwrap();
        let primeira = q.claim_due_jobs(RouteDomain::Llm, 1, 0, 10).await.unwrap();
        assert_eq!(primeira[0].attempts, 1);
        let segunda = q.claim_due_jobs(RouteDomain::Llm, 1, 10, 20).await.unwrap();
        assert_eq!(segunda[0].attempts, 2);
        // Na janela do claim seguinte (now = 20, lease vencido), o job seria reentregue: vai para
        // dead letter e a vaga passa ao próximo vencido com tentativas.
        let vivo = job("vivo", RouteDomain::Llm, 15);
        let id_vivo = vivo.id;
        q.enqueue(vivo).await.unwrap();
        let lote = q.claim_due_jobs(RouteDomain::Llm, 1, 20, 30).await.unwrap();
        assert_eq!(lote.len(), 1, "a vaga do job morto vai para o próximo");
        assert_eq!(lote[0].id, id_vivo);
        let morto = q.ler(id_veneno).await;
        assert_eq!(morto.status, RouterJobStatus::DeadLetter);
        assert_eq!(morto.last_error.as_deref(), Some("lease expirado"));
        assert_eq!(morto.attempts, 2, "attempts não passa de max_attempts");
        assert_eq!(morto.lease_until_ms, None);
        // Foi para dead letter: nem o último dono consegue mais concluí-lo.
        assert!(lease_lost(
            q.mark_completed(&posse(&segunda[0])).await,
            id_veneno
        ));

        // Retry agendado na última tentativa: quando vence, vai para dead letter em vez de sair.
        let ultimo = RouterJob {
            max_attempts: 1,
            ..job("ultimo", RouteDomain::Tts, 0)
        };
        let id_ultimo = ultimo.id;
        q.enqueue(ultimo).await.unwrap();
        let lote = q
            .claim_due_jobs(RouteDomain::Tts, 1, 0, 1_000)
            .await
            .unwrap();
        q.schedule_retry(&posse(&lote[0]), 500, "transiente")
            .await
            .unwrap();
        assert!(q
            .claim_due_jobs(RouteDomain::Tts, 1, 499, 2_000)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            q.ler(id_ultimo).await.status,
            RouterJobStatus::RetryScheduled,
            "antes de vencer, o retry fica como está"
        );
        assert!(q
            .claim_due_jobs(RouteDomain::Tts, 1, 500, 2_000)
            .await
            .unwrap()
            .is_empty());
        let morto = q.ler(id_ultimo).await;
        assert_eq!(morto.status, RouterJobStatus::DeadLetter);
        assert_eq!(morto.last_error.as_deref(), Some("tentativas esgotadas"));
        assert_eq!(morto.attempts, 1);
    }

    /// `limit = 0` não entrega nem altera nada; `enqueue` com `id` repetido é no-op.
    async fn contrato_limite_zero_e_id_repetido(q: &dyn FilaTestavel) {
        let original = job("original", RouteDomain::Stt, 0);
        let id = original.id;
        q.enqueue(original.clone()).await.unwrap();
        let lote = q
            .claim_due_jobs(RouteDomain::Stt, 1, 0, 1_000)
            .await
            .unwrap();
        assert_eq!(lote[0].attempts, 1);

        // Mesmo id, outra chave: não sobrescreve (zeraria `attempts` e a posse).
        let copia = RouterJob {
            idempotency_key: "outra-chave".into(),
            ..original
        };
        q.enqueue(copia).await.unwrap();
        let lido = q.ler(id).await;
        assert_eq!(lido.idempotency_key, "original");
        assert_eq!(lido.status, RouterJobStatus::InProgress);
        assert_eq!(lido.attempts, 1);

        // limit = 0 com o lease vencido e tentativas restantes: nada sai e nada muda.
        assert!(q
            .claim_due_jobs(RouteDomain::Stt, 0, 5_000, 9_000)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(q.ler(id).await.lease_until_ms, Some(1_000));
        q.mark_completed(&posse(&lote[0])).await.unwrap();
    }

    #[tokio::test]
    async fn contrato_compartilhado_in_memory() {
        // Cada cenário começa de uma fila vazia.
        contrato_idempotencia_e_posse_unica(&InMemoryJobQueue::new()).await;
        contrato_dominio_e_vencimento(&InMemoryJobQueue::new()).await;
        contrato_vencimento_separado_do_lease(&InMemoryJobQueue::new()).await;
        contrato_ordem_e_limite(&InMemoryJobQueue::new()).await;
        contrato_concluir(&InMemoryJobQueue::new()).await;
        contrato_retry_e_dead_letter(&InMemoryJobQueue::new()).await;
        contrato_fencing_de_posse(&InMemoryJobQueue::new()).await;
        contrato_lease_vencido_sem_novo_dono_ainda_conclui(&InMemoryJobQueue::new()).await;
        contrato_teto_de_tentativas(&InMemoryJobQueue::new()).await;
        contrato_limite_zero_e_id_repetido(&InMemoryJobQueue::new()).await;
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
        contrato_vencimento_separado_do_lease(&nova()).await;
        contrato_ordem_e_limite(&nova()).await;
        contrato_concluir(&nova()).await;
        contrato_retry_e_dead_letter(&nova()).await;
        contrato_fencing_de_posse(&nova()).await;
        contrato_lease_vencido_sem_novo_dono_ainda_conclui(&nova()).await;
        contrato_teto_de_tentativas(&nova()).await;
        contrato_limite_zero_e_id_repetido(&nova()).await;
    }

    #[tokio::test]
    async fn empate_sai_na_ordem_de_chegada_nas_duas_implementacoes() {
        // Mesmo `next_attempt_at_ms`: desempata a chegada (`created_at_ms` / sequência do enqueue).
        let root = tempfile::tempdir().unwrap();
        let relogio = Arc::new(AtomicUsize::new(0));
        let tique = Arc::clone(&relogio);
        let sqlite =
            SqliteRouterJobQueue::new(banco(root.path())).with_clock(Arc::new(move || {
                tique.fetch_add(1, Ordering::SeqCst) as i64
            }));
        let memoria = InMemoryJobQueue::new();
        for q in [&sqlite as &dyn FilaTestavel, &memoria] {
            let ids: Vec<Uuid> = (0..5)
                .map(|n| job(&format!("e{n}"), RouteDomain::Llm, 7))
                .map(|j| j.id)
                .collect();
            for (n, id) in ids.iter().enumerate() {
                q.enqueue(RouterJob {
                    id: *id,
                    ..job(&format!("e{n}"), RouteDomain::Llm, 7)
                })
                .await
                .unwrap();
            }
            let lote = q
                .claim_due_jobs(RouteDomain::Llm, 10, 7, 100)
                .await
                .unwrap();
            let saida: Vec<Uuid> = lote.iter().map(|j| j.id).collect();
            assert_eq!(saida, ids, "empate em next_attempt_at_ms: ordem de chegada");
        }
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

        let claimed = q
            .claim_due_jobs(RouteDomain::Stt, 10, 1_000, 61_000)
            .await
            .unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, id);
    }

    #[tokio::test]
    async fn dono_antigo_nao_altera_a_linha() {
        // Mesmo cenário do contrato de fencing, conferindo a linha inteira no SQLite.
        let root = tempfile::tempdir().unwrap();
        let q = fila(banco(root.path()));
        let j = job("linha", RouteDomain::Llm, 0);
        let id = j.id;
        q.enqueue(j).await.unwrap();
        let a = q
            .claim_due_jobs(RouteDomain::Llm, 1, 0, 1_000)
            .await
            .unwrap();
        q.claim_due_jobs(RouteDomain::Llm, 1, 1_000, 2_000)
            .await
            .unwrap();
        let antes = q.get(id).await.unwrap().unwrap();

        assert!(lease_lost(
            q.schedule_retry(&posse(&a[0]), 99, "dono antigo").await,
            id
        ));
        assert!(lease_lost(
            q.mark_dead_letter(&posse(&a[0]), "dono antigo").await,
            id
        ));
        assert!(lease_lost(q.mark_completed(&posse(&a[0])).await, id));

        let depois = q.get(id).await.unwrap().unwrap();
        assert_eq!(depois.status, RouterJobStatus::InProgress);
        assert_eq!(depois.attempts, antes.attempts);
        assert_eq!(depois.lease_until_ms, Some(2_000));
        assert_eq!(depois.next_attempt_at_ms, antes.next_attempt_at_ms);
        assert_eq!(depois.last_error, None);
    }

    #[tokio::test]
    async fn lease_vencido_com_tentativas_esgotadas_vai_para_dead_letter() {
        let root = tempfile::tempdir().unwrap();
        let q = fila(banco(root.path()));
        let envenenado = RouterJob {
            max_attempts: 2,
            ..job("veneno", RouteDomain::Llm, 0)
        };
        let id = envenenado.id;
        q.enqueue(envenenado).await.unwrap();

        // Duas posses (attempts 1 e 2) que "morrem" sem concluir; cada lease vence em seguida.
        for esperado in 1..=2 {
            let agora = 2_000_000 * i64::from(esperado - 1);
            let lote = q
                .claim_due_jobs(RouteDomain::Llm, 1, agora, agora + 1_000_000)
                .await
                .unwrap();
            assert_eq!(lote.len(), 1, "posse {esperado} ainda é permitida");
            assert_eq!(lote[0].attempts, esperado);
        }

        // Lease vencido e attempts == max_attempts: não é reentregue, vai para dead_letter.
        let lote = q
            .claim_due_jobs(RouteDomain::Llm, 1, 4_000_000, 9_000_000)
            .await
            .unwrap();
        assert!(lote.is_empty(), "job envenenado não é reentregue");
        let lido = q.get(id).await.unwrap().unwrap();
        assert_eq!(lido.status, RouterJobStatus::DeadLetter);
        assert_eq!(lido.last_error.as_deref(), Some("lease expirado"));
        assert_eq!(lido.lease_until_ms, None);
        assert_eq!(lido.attempts, 2, "attempts não passa de max_attempts");

        // E continua fora da fila nas próximas chamadas.
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, i64::MAX, i64::MAX)
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn retry_vencido_sem_tentativas_vai_para_dead_letter() {
        let root = tempfile::tempdir().unwrap();
        let q = fila(banco(root.path()));
        let ultimo = RouterJob {
            max_attempts: 1,
            ..job("ultimo", RouteDomain::Llm, 0)
        };
        let id = ultimo.id;
        q.enqueue(ultimo).await.unwrap();
        let lote = q
            .claim_due_jobs(RouteDomain::Llm, 1, 0, 1_000)
            .await
            .unwrap();
        q.schedule_retry(&posse(&lote[0]), 500, "503")
            .await
            .unwrap();

        // Antes de vencer, o retry fica como está.
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, 499, 2_000)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            q.get(id).await.unwrap().unwrap().status,
            RouterJobStatus::RetryScheduled
        );

        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, 500, 2_000)
            .await
            .unwrap()
            .is_empty());
        let lido = q.get(id).await.unwrap().unwrap();
        assert_eq!(lido.status, RouterJobStatus::DeadLetter);
        assert_eq!(lido.last_error.as_deref(), Some("tentativas esgotadas"));
        assert_eq!(lido.attempts, 1);
    }

    #[tokio::test]
    async fn lease_vigente_com_tentativas_esgotadas_nao_vai_para_dead_letter() {
        let root = tempfile::tempdir().unwrap();
        let q = fila(banco(root.path()));
        let ultimo = RouterJob {
            max_attempts: 1,
            ..job("ultima", RouteDomain::Llm, 0)
        };
        let id = ultimo.id;
        q.enqueue(ultimo).await.unwrap();
        assert_eq!(
            q.claim_due_jobs(RouteDomain::Llm, 1, 1_000, 61_000)
                .await
                .unwrap()
                .len(),
            1
        );

        // Lease ainda vigente (now 1.000 < 61.000): o job está em andamento, não morto.
        assert!(q
            .claim_due_jobs(RouteDomain::Llm, 1, 1_000, 61_000)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            q.get(id).await.unwrap().unwrap().status,
            RouterJobStatus::InProgress
        );
    }

    #[tokio::test]
    async fn default_do_sql_e_o_mesmo_max_attempts_do_router() {
        // Um só padrão: a coluna `max_attempts` (DEFAULT da migração v2) = DEFAULT_MAX_ATTEMPTS.
        let root = tempfile::tempdir().unwrap();
        let db = banco(root.path());
        let padrao: u32 = db
            .write(|c| {
                c.execute(
                    "INSERT INTO router_jobs (id, domain, idempotency_key, privacy_profile,
                        payload_ref_json, status, next_attempt_at_ms, created_at_ms, updated_at_ms)
                     VALUES ('x', 'stt', 'k', 'hybrid_with_local_fallback', '{}', 'pending', 0, 0, 0)",
                    [],
                )?;
                Ok(c.query_row(
                    "SELECT max_attempts FROM router_jobs WHERE id = 'x'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(padrao, DEFAULT_MAX_ATTEMPTS);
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
                    let lote = q
                        .claim_due_jobs(RouteDomain::Llm, 3, 1_000, 61_000)
                        .await
                        .unwrap();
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
