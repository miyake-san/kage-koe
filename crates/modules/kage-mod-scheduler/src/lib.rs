//! Motor de agendamento de exportações (Áudio + `.txt` + Resumos) com catch-up pós-hibernação.

use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("expressão cron inválida: {0}")]
    InvalidCron(String),
    #[error("falha ao exportar para destino: {0}")]
    Destination(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ExportArtifact {
    AudioOriginal,
    TranscriptTxt,
    SummaryMarkdown,
    SummaryPdf,
    SummaryDocx,
    BundleZip,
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
    pub artifacts: Vec<ExportArtifact>,
    pub destination: ExportDestination,
    pub calendar_filter: Option<String>,
    pub catch_up_on_wake: bool,
    pub last_run_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait ExportScheduler: Send + Sync {
    async fn run_due_jobs(&self, now: DateTime<Utc>) -> Result<usize, SchedulerError>;
}
