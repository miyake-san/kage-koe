//! Motor de agendamento de exportações (Áudio + `.txt` + Resumos) com catch-up pós-hibernação.
//!
//! Primitivas desta crate (RFC 04 §3.4, RFC 08 §4.1/§4.4; tarefa T08):
//!
//! - [`cron`]: próximas execuções com `croner` + `chrono-tz` no fuso do usuário (DST-aware);
//! - [`catchup`]: política de catch-up coalescido (uma única rodada após suspensão);
//! - [`lock`]: exclusão mútua entre instâncias via `fs2` (`AlreadyRunning`);
//! - [`hash_store`] e [`plan`]: plano incremental por SHA-256 atrás da trait [`ArtifactHashStore`];
//! - [`naming`]: nomes parametrizados e sanitizados para os três sistemas operacionais;
//! - [`destination`]: destino `LocalFolder` com cópia atômica;
//! - [`clock`]: relógio injetável (testes de tempo sem dormir).
//!
//! A crate é puramente lógica e síncrona: não abre rede, não usa SQLite diretamente e nada aqui
//! toca o Core. Destinos de rede, `ArtifactHashStore` em SQLite, `LaunchAgent` e o binário `kage`
//! ficam para ondas posteriores.

pub mod catchup;
pub mod clock;
pub mod cron;
pub mod destination;
pub mod error;
pub mod hash_store;
pub mod lock;
pub mod naming;
pub mod plan;

use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use catchup::{plan_due, CatchUpPolicy, DuePlan, RunTrigger};
pub use clock::{Clock, ManualClock, SystemClock};
pub use cron::CronSchedule;
pub use destination::{ExportWriter, LocalFolderDestination, WrittenArtifact};
pub use error::SchedulerError;
pub use hash_store::{ArtifactHashStore, ArtifactKey, ArtifactRecord, InMemoryArtifactHashStore};
pub use lock::{SchedulerLock, SchedulerLockGuard};
pub use naming::{NamingContext, NamingPattern};
pub use plan::{
    plan_incremental, run_export, sha256_file, ExportCandidate, ExportPlan, ExportReason,
    ExportReport, ExportRun, ExportedItem, FailedExport, PlannedExport, SkippedExport,
};

/// Artefato exportável de uma sessão.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExportArtifact {
    AudioOriginal,
    TranscriptTxt,
    SummaryMarkdown,
    SummaryPdf,
    SummaryDocx,
    BundleZip,
}

impl ExportArtifact {
    /// Identificador estável usado como `artifact_kind` em `export_artifact_hashes` (RFC 07 §3.3)
    /// e como token `{tipo}` no padrão de nomes.
    pub fn kind(self) -> &'static str {
        match self {
            Self::AudioOriginal => "audio",
            Self::TranscriptTxt => "transcript",
            Self::SummaryMarkdown => "summary_md",
            Self::SummaryPdf => "summary_pdf",
            Self::SummaryDocx => "summary_docx",
            Self::BundleZip => "bundle",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ExportDestination {
    LocalFolder { path: PathBuf },
    S3Compatible { bucket: String, prefix: String },
    WebDav { endpoint: String },
    Webhook { url: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledExportJob {
    pub id: Uuid,
    pub name: String,
    pub cron_expr: String,
    /// Fuso IANA do usuário no qual `cron_expr` é interpretado (ex.: `America/Sao_Paulo`).
    pub timezone: String,
    /// Padrão de nomes dos arquivos exportados (ver [`NamingPattern`]).
    pub naming_pattern: String,
    pub artifacts: Vec<ExportArtifact>,
    pub destination: ExportDestination,
    pub calendar_filter: Option<String>,
    pub catch_up_on_wake: bool,
    pub enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait ExportScheduler: Send + Sync {
    async fn run_due_jobs(&self, now: DateTime<Utc>) -> Result<usize, SchedulerError>;
}
