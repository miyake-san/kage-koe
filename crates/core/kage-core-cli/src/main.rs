//! CLI headless do Anel Interno (`kage-core`).
//!
//! Escopo restrito ao Core (RFC 07 §1.2.4): `record`, `transcribe`, `sessions`, `search`, `status`,
//! `doctor`, `models`. Exportações agendadas, resumos, conversão e MCP pertencem à CLI externa `kage`
//! (`apps/cli`). `transcribe`/`models` chegam na fatia 4 do Marco 0.

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
#[cfg(all(target_os = "macos", feature = "macos-live"))]
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use kage_core_audio::MicDeviceSelection;
#[cfg(all(target_os = "macos", feature = "macos-live"))]
use kage_core_bus::AudioChannelSource;
use kage_core_storage::{
    effective_exe_dir, AppRuntimeDirs, OsBaseDirs, SessionStore, SqliteSessionStore, StorageError,
    WorkspacePaths,
};

pub mod models;
#[cfg(all(target_os = "macos", feature = "macos-live"))]
mod record;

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
    /// Grava uma sessão (mic + áudio do sistema) com transcrição ao vivo. Ctrl+C encerra.
    Record(RecordArgs),
    /// Transcreve um arquivo de áudio (`audio.wav`/`audio.flac`) numa nova sessão `completed`.
    Transcribe {
        path: PathBuf,
        #[command(flatten)]
        args: TranscribeArgs,
    },
    /// Gerencia modelos locais (listar, baixar, verificar, remover).
    Models(ModelsArgs),
}

#[derive(Args, Debug)]
pub struct ModelsArgs {
    #[command(subcommand)]
    pub action: ModelsActionArgs,
}

#[derive(Subcommand, Debug)]
pub enum ModelsActionArgs {
    /// Lista os modelos do catálogo embutido e se estão instalados/verificados.
    List,
    /// Baixa e verifica um modelo do catálogo (exige `--features model-download`).
    Download {
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Verifica se um modelo (ou todos) está instalado e com SHA-256 conferido.
    Verify {
        #[arg(value_name = "ID")]
        id: Option<String>,
    },
    /// Remove um modelo instalado.
    Remove {
        #[arg(value_name = "ID")]
        id: String,
    },
}

#[derive(Args, Debug)]
pub struct TranscribeArgs {
    /// Título da sessão (nome da pasta e busca).
    #[arg(long)]
    pub title: Option<String>,
    /// Idioma da transcrição (Apple Speech on-device).
    #[arg(long, default_value = "pt-BR")]
    pub lang: String,
    /// Etiquetas da sessão (repetível).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
    /// Canal usado quando o áudio é mono: `mic` (Você) ou `system` (Remoto; padrão).
    #[arg(long, default_value = "system", value_name = "mic|system")]
    pub channel: String,
}

#[derive(Args, Debug)]
pub struct RecordArgs {
    /// Título da sessão (nome da pasta e busca).
    #[arg(long)]
    pub title: Option<String>,
    /// Grava só o microfone (sem o áudio do sistema).
    #[arg(long)]
    pub mic_only: bool,
    /// Captura o áudio só destes processos (repetível). Padrão: todo o áudio do sistema.
    #[arg(long = "pid", value_name = "PID")]
    pub pids: Vec<u32>,
    /// Microfone: `auto` (evita Bluetooth/virtuais), `default` (padrão do sistema) ou o UID.
    #[arg(long, default_value = "auto", value_name = "auto|default|UID")]
    pub mic: MicDeviceSelection,
    /// Idioma da transcrição (Apple Speech on-device).
    #[arg(long, default_value = "pt-BR")]
    pub lang: String,
    /// Grava só o áudio, sem transcrever.
    #[arg(long)]
    pub no_transcribe: bool,
    /// Encerra sozinho depois destes segundos.
    #[arg(long, value_name = "SEGUNDOS")]
    pub duration: Option<u64>,
    /// Etiquetas da sessão (repetível).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
}

impl Command {
    /// Comandos que pedem permissões do TCC (microfone, áudio do sistema, fala).
    fn needs_tcc(&self) -> bool {
        cfg!(all(target_os = "macos", feature = "macos-live"))
            && matches!(self, Self::Record(_) | Self::Transcribe { .. })
    }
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

fn print_json(value: &impl serde::Serialize) -> Result<(), Box<dyn Error>> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(StorageError::from)?
    );
    Ok(())
}

async fn run(cli: Cli) -> Result<(), Box<dyn Error>> {
    let paths = resolve_paths();
    let store = SqliteSessionStore::open(paths.clone())?;

    match cli.command {
        #[cfg(all(target_os = "macos", feature = "macos-live"))]
        Command::Record(args) => record::run(store, args, cli.json).await?,
        #[cfg(not(all(target_os = "macos", feature = "macos-live")))]
        Command::Record(_) => {
            return Err(
                "este kage-core foi compilado sem captura de áudio; no macOS, use \
                        `cargo build -p kage-core-cli --features macos-live`"
                    .into(),
            )
        }
        #[cfg(all(target_os = "macos", feature = "macos-live"))]
        Command::Transcribe { path, args } => {
            let mono = match args.channel.as_str() {
                "mic" => AudioChannelSource::LocalMic,
                "system" => AudioChannelSource::SystemAudio,
                other => {
                    return Err(format!("--channel inválido: `{other}` (use mic|system)").into())
                }
            };
            let ta = kage_core_cli::transcribe::TranscribeArgs {
                input: path,
                title: args.title,
                tags: args.tags,
                lang: args.lang,
                channel: mono,
            };
            kage_core_cli::transcribe::run(Arc::new(store), ta, cli.json).await?;
        }
        Command::Models(args) => {
            let action = match args.action {
                ModelsActionArgs::List => models::ModelsAction::List,
                ModelsActionArgs::Download { id } => models::ModelsAction::Download { id },
                ModelsActionArgs::Verify { id } => models::ModelsAction::Verify { id },
                ModelsActionArgs::Remove { id } => models::ModelsAction::Remove { id },
            };
            models::run(paths, action, cli.json).await?;
        }
        #[cfg(not(all(target_os = "macos", feature = "macos-live")))]
        Command::Transcribe { .. } => {
            return Err(
                "este kage-core foi compilado sem transcrição; compile com Apple Speech no macOS:
                        `cargo build -p kage-core-cli --features macos-live`"
                    .into(),
            )
        }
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
                    // O trecho pode atravessar linhas da transcrição; numa linha só, fica alinhado.
                    h.snippet.split_whitespace().collect::<Vec<_>>().join(" "),
                    h.dir_path.display()
                );
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Antes do runtime: relança o binário como o próprio responsável no TCC (ver src/tcc.rs).
    if cli.command.needs_tcc()
        && kage_core_cli::tcc::ensure_responsible_or_exit()
            == kage_core_cli::tcc::Responsibility::Unavailable
    {
        eprintln!("⚠ não foi possível tornar o kage-core o processo responsável no TCC");
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("kage-core: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("kage-core: {err}");
            ExitCode::FAILURE
        }
    }
}
