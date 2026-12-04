//! Armazenamento local Filesystem-First + resolução determinística (Instalado vs. Portátil).
//!
//! Estrutura transparente de pastas (pronta para Finder, Obsidian e agendamentos):
//! `<workspace>/recordings/YYYY/MM/YYYY-MM-DD_HH-MM_<slug>/`
//!   - `metadata.json`
//!   - `audio.opus` (ou `.wav`)
//!   - `transcript.txt`
//!   - `transcript.json`
//!   - `notes.md`
//!   - `summary.md`
//!   - `exports/`

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("erro de I/O no armazenamento local: {0}")]
    Io(#[from] std::io::Error),
    #[error("erro de serialização JSON: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeMode {
    Portable,
    Installed,
}

#[derive(Debug, Clone)]
pub struct WorkspacePaths {
    pub mode: RuntimeMode,
    pub root_dir: PathBuf,
    pub system_dir: PathBuf,
    pub recordings_dir: PathBuf,
    pub stories_dir: PathBuf,
    pub templates_dir: PathBuf,
    pub models_dir: PathBuf,
    pub sqlite_path: PathBuf,
}

impl WorkspacePaths {
    /// Resolve caminhos com prioridade determinística:
    /// 1. Variável `KAGE_KOE_DATA_DIR` (se fornecida)
    /// 2. Modo portátil se existir `portable.mode` ao lado do executável
    /// 3. Diretório padrão do usuário (`default_user_dir`)
    pub fn resolve(exe_dir: &Path, default_user_dir: &Path, env_override: Option<PathBuf>) -> Self {
        let (mode, root_dir) = if let Some(override_dir) = env_override {
            (RuntimeMode::Portable, override_dir)
        } else if exe_dir.join("portable.mode").exists() {
            (RuntimeMode::Portable, exe_dir.join("data"))
        } else {
            (RuntimeMode::Installed, default_user_dir.to_path_buf())
        };

        let system_dir = root_dir.join("_system");
        Self {
            mode,
            recordings_dir: root_dir.join("recordings"),
            stories_dir: root_dir.join("stories"),
            templates_dir: system_dir.join("templates"),
            models_dir: system_dir.join("models"),
            sqlite_path: system_dir.join("index.sqlite"),
            system_dir,
            root_dir,
        }
    }

    /// Calcula o diretório legível para uma nova sessão de gravação.
    pub fn session_dir(&self, started_at: DateTime<Utc>, slug: &str) -> PathBuf {
        let clean_slug = sanitize_slug(slug);
        let year = started_at.format("%Y").to_string();
        let month = started_at.format("%m").to_string();
        let folder = format!("{}_{}", started_at.format("%Y-%m-%d_%H-%M"), clean_slug);
        self.recordings_dir.join(year).join(month).join(folder)
    }
}

pub fn sanitize_slug(input: &str) -> String {
    let slug: String = input
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "session".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_env_override_as_portable() {
        let paths = WorkspacePaths::resolve(
            Path::new("/Applications/KageKoe.app/Contents/MacOS"),
            Path::new("/Users/me/Meetings"),
            Some(PathBuf::from("/tmp/kage-custom")),
        );
        assert_eq!(paths.mode, RuntimeMode::Portable);
        assert_eq!(paths.sqlite_path, PathBuf::from("/tmp/kage-custom/_system/index.sqlite"));
    }

    #[test]
    fn sanitizes_session_slug() {
        assert_eq!(sanitize_slug("Revisão Arquitetura #1!"), "revis-o-arquitetura--1");
        assert_eq!(sanitize_slug("   "), "session");
    }
}
