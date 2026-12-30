//! Armazenamento local Filesystem-First + índice SQLite FTS5 (Anel Interno).
//!
//! Estrutura transparente de pastas (pronta para Finder, Obsidian e agendamentos):
//! `<workspace>/recordings/YYYY/MM/YYYY-MM-DD_HH-MM_<slug>/`
//!   - `metadata.json` (contrato canônico, `schema_version = 1`)
//!   - `audio.opus` (ou `.wav`; `.part` durante a gravação, recuperável após crash)
//!   - `transcript.txt` / `transcript.json` (e `transcript.prev.json` depois de uma retranscrição)
//!   - `notes.md` (nunca sobrescrito sem ação explícita)
//!   - `bookmarks.json` (marcadores; criado no primeiro, `schema_version = 1`)
//!   - `summary.md`, `exports/`
//!
//! Em `<workspace>/_system/session-locks/` fica um arquivo de trava por sessão em uso
//! ([`SessionLease`]).
//!
//! Este crate é o **único** do workspace que fala SQLite diretamente (RFC 07 §1.2.1). Todas as
//! escritas passam pelo ator escritor de [`Database`]; módulos externos recebem o handle injetado.
//!
//! # Onde vive cada fila/armazém (todos sobre o mesmo [`Database`])
//!
//! | Tabela | Porta (trait) | Quem define a porta | Implementação SQLite (aqui) |
//! |---|---|---|---|
//! | `router_jobs` | `kage_core_router::DurableJobQueue` | `kage-core-router` | [`SqliteRouterJobQueue`] |
//! | `pipeline_jobs` | [`PipelineJobQueue`] | `kage-core-storage` | [`SqlitePipelineJobQueue`] |
//! | `export_artifact_hashes` | `kage_core_bus::ArtifactHashStore` | `kage-core-bus` | [`SqliteArtifactHashStore`] |
//!
//! O agendador (`kage-mod-scheduler`) só conhece a porta do bus; quem monta o motor injeta o
//! [`SqliteArtifactHashStore`]. Essa porta é síncrona: use-a fora do runtime async ou dentro de
//! `spawn_blocking` (ver [`Database::write_blocking`]).

pub mod artifact_hashes;
mod atomic;
pub mod audio_codec;
mod bookmarks;
mod db;
pub mod migrations;
mod paths;
pub mod pipeline_jobs;
mod reconcile;
pub mod recovery;
pub mod router_jobs;
mod session_detail;
mod session_files;
mod session_lock;
mod session_store;
pub mod vault;

use std::path::PathBuf;

use kage_core_bus::SessionId;
use thiserror::Error;

pub use artifact_hashes::SqliteArtifactHashStore;
pub use atomic::{atomic_write_bytes, sha256_file, sha256_hex};
pub use bookmarks::{Bookmark, BookmarksFile, BOOKMARKS_SCHEMA_VERSION};
pub use db::Database;
pub use migrations::Migration;
pub use paths::{
    effective_exe_dir, is_system_dir, sanitize_slug, AppRuntimeDirs, OsBaseDirs, RuntimeMode,
    WorkspacePaths, BUNDLE_ID,
};
pub use pipeline_jobs::{JobStatus, PipelineJob, PipelineJobQueue, SqlitePipelineJobQueue};
pub use router_jobs::SqliteRouterJobQueue;
pub use session_detail::{DetailWarning, SessionDetail, SessionNotes};
pub use session_lock::SessionLease;
pub use session_store::{
    AudioFileInfo, FailedSession, FinalAudioFormat, FinalizedSession, IndexStats, RecoveryReport,
    ReplacedTranscript, SearchHit, SessionMetadataFile, SessionStatus, SessionStore,
    SessionSummary, SqliteSessionStore, TranscriptFile, METADATA_SCHEMA_VERSION,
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
    #[error("arquivo da sessão inválido: {0}")]
    CorruptedFile(String),
    #[error("falha ao recuperar áudio parcial: {0}")]
    Recovery(String),
}

impl From<rusqlite::Error> for StorageError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Database(err.to_string())
    }
}
