//! CLI headless do Anel Interno (`kage-core`).
//!
//! Escopo restrito ao Core (RFC 07 §1.2.4): `record`, `transcribe`, `sessions`, `search`, `status`,
//! `doctor`, `models`. Exportações agendadas, resumos, conversão e MCP pertencem à CLI externa `kage`
//! (`apps/cli`). `record`/`transcribe`/`models` chegam nas fatias 3–4 do Marco 0.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use kage_core_storage::{
    effective_exe_dir, AppRuntimeDirs, OsBaseDirs, SessionStore, SqliteSessionStore, StorageError,
    WorkspacePaths,
};

#[derive(Parser)]
#[command(
    name = "kage-core",
    version,
    about = "kage-koe (影声) — CLI headless do Core"
)]
struct Cli {
    /// Saída em JSON (para scripts e integrações).
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Mostra modo de execução, caminhos resolvidos e estatísticas do índice.
    Status,
    /// Executa a recuperação anti-crash (áudio `.part`, temporários órfãos, reindexação).
    Doctor,
    /// Lista as sessões mais recentes.
    Sessions {
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Busca textual (FTS5, sem acentos) em títulos, notas, resumos e transcrições.
    Search {
        /// Termos de busca (AND implícito, correspondência por prefixo).
        #[arg(required = true)]
        terms: Vec<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
}

fn resolve_paths() -> WorkspacePaths {
    let current_exe = std::env::current_exe().ok();
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    let exe_dir = effective_exe_dir(current_exe.as_deref(), appimage.as_deref());
    let default_dir = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| PathBuf::from(h).join("Meetings"))
        .unwrap_or_else(|| PathBuf::from("./kage-koe-data"));
    let env_override = std::env::var_os("KAGE_KOE_DATA_DIR").map(PathBuf::from);
    WorkspacePaths::resolve(&exe_dir, &default_dir, env_override)
}

fn fmt_duration(ms: u64) -> String {
    let s = ms / 1000;
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

fn print_json(value: &impl serde::Serialize) -> Result<(), StorageError> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

async fn run(cli: Cli) -> Result<(), StorageError> {
    let paths = resolve_paths();
    let store = SqliteSessionStore::open(paths.clone())?;

    match cli.command {
        Command::Status => {
            let stats = store.stats().await?;
            let runtime =
                OsBaseDirs::detect().map(|os| AppRuntimeDirs::from_workspace(&paths, &os));
            if cli.json {
                return print_json(&serde_json::json!({
                    "mode": format!("{:?}", paths.mode),
                    "root_dir": paths.root_dir,
                    "sqlite_path": paths.sqlite_path,
                    "config_file": runtime.as_ref().map(AppRuntimeDirs::config_file),
                    "logs_dir": runtime.as_ref().map(|r| r.logs_dir.clone()),
                    "stats": stats,
                }));
            }
            println!("kage-core (影声) — Core Headless CLI");
            println!("Modo:      {:?}", paths.mode);
            println!("Workspace: {}", paths.root_dir.display());
            println!("Índice:    {}", paths.sqlite_path.display());
            if let Some(rt) = runtime {
                println!("Config:    {}", rt.config_file().display());
                println!("Logs:      {}", rt.logs_dir.display());
            }
            println!(
                "Sessões: {} | Segmentos: {} | Gravando: {}",
                stats.sessions, stats.segments, stats.recording
            );
        }
        Command::Doctor => {
            let report = store.recover_on_startup().await?;
            if cli.json {
                return print_json(&report);
            }
            println!(
                "Temporários órfãos removidos: {}",
                report.temp_files_cleaned
            );
            println!(
                "Áudios .part reparados:       {}",
                report.audio_headers_repaired
            );
            println!(
                "Sessões interrompidas fechadas: {}",
                report.interrupted_sessions_recovered
            );
            println!(
                "Sessões reindexadas do disco: {}",
                report.orphaned_sessions_reindexed
            );
            for p in &report.skipped_active_parts {
                println!("  ⏺ ignorado (gravação ativa): {}", p.display());
            }
            for p in &report.unrecoverable_parts {
                println!("  ⚠ não recuperável (mantido intacto): {}", p.display());
            }
        }
        Command::Sessions { limit, offset } => {
            let sessions = store.list_sessions(limit, offset).await?;
            if cli.json {
                return print_json(&sessions);
            }
            if sessions.is_empty() {
                println!("Nenhuma sessão em {}", paths.recordings_dir.display());
            }
            for s in sessions {
                let title = if s.title.is_empty() {
                    "(sem título)"
                } else {
                    s.title.as_str()
                };
                println!(
                    "{}  {}  {:<10} {:>4} seg  {}\n    {}",
                    s.started_at.format("%Y-%m-%d %H:%M"),
                    fmt_duration(s.duration_ms),
                    s.status.as_str(),
                    s.segment_count,
                    title,
                    s.dir_path.display()
                );
            }
        }
        Command::Search { terms, limit } => {
            let hits = store.search_fts(&terms.join(" "), limit).await?;
            if cli.json {
                return print_json(&hits);
            }
            if hits.is_empty() {
                println!("Nenhum resultado.");
            }
            for h in hits {
                let at = h
                    .matched_start_ms
                    .map(|ms| format!(" @ {}", fmt_duration(ms)))
                    .unwrap_or_default();
                println!(
                    "{}  {}{}\n    {}\n    {}",
                    h.started_at.format("%Y-%m-%d %H:%M"),
                    h.title,
                    at,
                    h.snippet,
                    h.dir_path.display()
                );
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("kage-core: {err}");
            ExitCode::FAILURE
        }
    }
}
