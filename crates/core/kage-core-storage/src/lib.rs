//! Armazenamento local Filesystem-First + índice SQLite FTS5 (Anel Interno).
//!
//! Estrutura transparente de pastas (pronta para Finder, Obsidian e agendamentos):
//! `<workspace>/recordings/YYYY/MM/YYYY-MM-DD_HH-MM_<slug>/`
//!   - `metadata.json` (contrato canônico, `schema_version = 1`)
//!   - `audio.opus` (ou `.wav`; `.part` durante a gravação, recuperável após crash)
//!   - `transcript.txt` / `transcript.json`
//!   - `notes.md` (nunca sobrescrito sem ação explícita)
//!   - `summary.md`, `exports/`
//!
//! Este crate é o **único** do workspace que fala SQLite diretamente (RFC 07 §1.2.1). Todas as
//! escritas passam pelo ator escritor de [`Database`]; módulos externos recebem o handle injetado.

mod atomic;
pub mod audio_codec;
mod db;
pub mod migrations;
mod paths;
pub mod pipeline_jobs;
pub mod recovery;
mod session_store;
pub mod vault;

use std::path::PathBuf;

use kage_core_bus::SessionId;
use thiserror::Error;

pub use atomic::{atomic_write_bytes, sha256_file, sha256_hex};
pub use db::Database;
pub use migrations::Migration;
pub use paths::{
    effective_exe_dir, is_system_dir, sanitize_slug, AppRuntimeDirs, OsBaseDirs, RuntimeMode,
    WorkspacePaths, BUNDLE_ID,
};
pub use pipeline_jobs::{JobStatus, PipelineJob, PipelineJobQueue, SqlitePipelineJobQueue};
pub use session_store::{
    AudioFileInfo, FinalAudioFormat, FinalizedSession, IndexStats, RecoveryReport, SearchHit,
    SessionMetadataFile, SessionStatus, SessionStore, SessionSummary, SqliteSessionStore,
    TranscriptFile, METADATA_SCHEMA_VERSION,
};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("erro de I/O no armazenamento local: {0}")]
    Io(#[from] std::io::Error),
    #[error("erro de serialização JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("erro no índice SQLite: {0}")]
    Database(String),
    #[error("sessão não encontrada: {0}")]
    SessionNotFound(SessionId),
    #[error("conflito de versão otimista no arquivo: {0}")]
    Conflict(String),
    #[error("caminho inválido: {0}")]
    InvalidPath(PathBuf),
    #[error("falha ao recuperar áudio parcial: {0}")]
    Recovery(String),
}

impl From<rusqlite::Error> for StorageError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Database(err.to_string())
    }
}
