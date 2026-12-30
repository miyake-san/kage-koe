//! CLI headless do Anel Interno (`kage-core`).
//!
//! Escopo restrito ao Core (RFC 07 §1.2.4): `record`, `transcribe`, `sessions`, `search`, `status`,
//! `doctor`, `models`, `speech` (Apple Speech: estado e assets do `SpeechAnalyzer`). Exportações agendadas, resumos, conversão e MCP pertencem à CLI externa `kage`
//! (`apps/cli`). `transcribe`/`models` chegam na fatia 4 do Marco 0.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use kage_core_audio::MicDeviceSelection;
use kage_core_bus::AudioChannelSource;
use kage_core_cli::bleed::{BleedGateConfig, DEFAULT_RATIO};
use kage_core_cli::config::{self, CoreConfig, Overrides, VadPaths};
use kage_core_cli::logging::{self, CommandLog, LogOptions};
use kage_core_cli::transcription::{self, whisper::WhisperOptions, ChannelVads};
use kage_core_storage::{
    AppRuntimeDirs, OsBaseDirs, RecoveryReport, SessionStore, SqliteSessionStore, StorageError,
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
    /// Mostra o log no stderr (`-v` info, `-vv` debug, `-vvv` trace). O arquivo JSON em
    /// `logs_dir` (ver `status`) é sempre gravado; `RUST_LOG` também liga o stderr.
    #[arg(short, long, global = true, action = ArgAction::Count)]
    verbose: u8,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Mostra modo de execução, caminhos resolvidos e estatísticas do índice.
    Status,
    /// Executa a recuperação anti-crash (áudio `.part`, temporários órfãos, reindexação) e diz se a
    /// ONNX Runtime do detector de fala carrega e de onde ela veio.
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
    /// Transcreve um arquivo de áudio (`audio.wav`/`audio.flac`) numa nova sessão `completed`, ou
    /// retranscreve uma sessão existente com `--session <id>`.
    Transcribe {
        /// Arquivo `.wav`/`.flac` (não use junto com `--session`).
        #[arg(required_unless_present = "session", conflicts_with = "session")]
        path: Option<PathBuf>,
        #[command(flatten)]
        args: TranscribeArgs,
    },
    /// Gerencia modelos locais (listar, baixar, verificar, remover).
    Models(ModelsArgs),
    /// Apple Speech: estado dos backends e instalação dos assets do `SpeechAnalyzer` (macOS 26).
    Speech(SpeechArgs),
}

#[derive(Args, Debug)]
pub struct SpeechArgs {
    #[command(subcommand)]
    pub action: SpeechActionArgs,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum SpeechActionArgs {
    /// Mostra a permissão, o estado do idioma no `SpeechAnalyzer` e no `SFSpeechRecognizer` e qual
    /// backend uma gravação usaria. Se a permissão de Reconhecimento de Fala ainda não foi pedida,
    /// pede (como o `record`); nunca baixa nada.
    Status {
        /// Idioma BCP-47 (ex.: pt-BR, en-US).
        #[arg(value_name = "LOCALE", value_parser = parse_locale)]
        locale: String,
        /// Só consulta: não pede a permissão, mesmo que ela ainda não tenha sido pedida.
        #[arg(long)]
        no_prompt: bool,
    },
    /// Baixa e instala os assets do `SpeechAnalyzer` para o idioma (pode levar minutos). É o
    /// único comando que baixa modelos do Apple Speech; já instalado, não faz nada.
    Install {
        /// Idioma BCP-47 (ex.: pt-BR, en-US).
        #[arg(value_name = "LOCALE", value_parser = parse_locale)]
        locale: String,
    },
}

impl SpeechActionArgs {
    /// Idioma pedido (os dois subcomandos recebem um).
    pub fn locale(&self) -> &str {
        match self {
            Self::Status { locale, .. } | Self::Install { locale } => locale,
        }
    }
}

/// Idioma BCP-47 de forma simples (`pt-BR`, `zh-Hans-CN`, `en_US`): letras, dígitos, `-` e `_`.
fn parse_locale(s: &str) -> Result<String, String> {
    config::parse_locale(s)
        .ok_or_else(|| format!("`{}` não é um idioma BCP-47 (ex.: pt-BR, en-US)", s.trim()))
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

/// Valida o limiar do bleed gate já no parsing (vale em qualquer build).
fn parse_bleed_ratio(s: &str) -> Result<f32, String> {
    let ratio: f32 = s
        .parse()
        .map_err(|_| format!("`{s}` não é um número (ex.: 0.25)"))?;
    BleedGateConfig::from_flags(false, ratio)?;
    Ok(ratio)
}

/// Motor de STT do `transcribe`.
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EngineArg {
    /// Apple Speech on-device (pede a permissão de Reconhecimento de Fala; só no macOS).
    #[default]
    Apple,
    /// Whisper local no worker `kage-worker-stt` (sem permissões do macOS).
    Whisper,
}

#[derive(Args, Debug)]
pub struct TranscribeArgs {
    /// Retranscreve o áudio final de uma sessão (id ou prefixo único dele) e troca o transcript
    /// dela; o anterior fica em `transcript.prev.json`.
    #[arg(long, value_name = "ID")]
    pub session: Option<String>,
    /// Motor de STT.
    #[arg(long, value_enum, default_value_t = EngineArg::Apple)]
    pub engine: EngineArg,
    /// Modelo Whisper do catálogo (`kage-core models list`), baixado com `kage-core models
    /// download <ID>`. Só com `--engine whisper`. Padrão: whisper-large-v3-turbo-q5_0.
    #[arg(long, value_name = "ID")]
    pub model: Option<String>,
    /// Binário `kage-worker-stt`. Só com `--engine whisper`. Padrão: `KAGE_WORKER_STT`, senão o que
    /// está ao lado do `kage-core`. Não vale no KageKoe.app, que só usa o worker dele.
    #[arg(long, value_name = "CAMINHO")]
    pub worker: Option<PathBuf>,
    /// Título da sessão (nome da pasta e busca). Só para arquivo.
    #[arg(long, conflicts_with = "session")]
    pub title: Option<String>,
    /// Idioma do mic, "Você" (vai ao Apple Speech ou ao Whisper). Também o do canal mono `mic`.
    /// Padrão: o do `config.toml`, senão pt-BR.
    #[arg(long, value_name = "LOCALE")]
    pub lang: Option<String>,
    /// Idioma do áudio do sistema, "Remoto". Padrão: o do `config.toml`, senão o mesmo do mic.
    #[arg(long, value_name = "LOCALE")]
    pub lang_remote: Option<String>,
    /// Etiquetas da sessão (repetível). Só para arquivo.
    #[arg(long = "tag", value_name = "TAG", conflicts_with = "session")]
    pub tags: Vec<String>,
    /// Canal usado quando o áudio é mono: `mic` (Você) ou `system` (Remoto). Padrão: `system`
    /// para arquivo; com `--session`, o canal do transcript atual (se for um só).
    #[arg(long, value_name = "mic|system")]
    pub channel: Option<String>,
    /// Não descarta as falas do mic que são só o alto-falante vazando (arquivos estéreo).
    #[arg(long, conflicts_with = "bleed_gate")]
    pub no_bleed_gate: bool,
    /// Liga o bleed gate mesmo que o `config.toml` o desligue.
    #[arg(long)]
    pub bleed_gate: bool,
    /// Bleed gate: razão `mic_rms / sistema_rms` abaixo da qual a fala do mic é eco.
    #[arg(long, default_value_t = DEFAULT_RATIO, value_name = "RAZÃO", value_parser = parse_bleed_ratio)]
    pub bleed_ratio: f32,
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
    /// Microfone: `default` (segue a entrada padrão do sistema, mesmo se ela mudar durante a
    /// gravação; o mic de um fone Bluetooth põe o fone em modo chamada), `auto` (evita
    /// Bluetooth/virtuais) ou o UID. Padrão: o do `config.toml`, senão `default`.
    #[arg(long, value_name = "default|auto|UID")]
    pub mic: Option<MicDeviceSelection>,
    /// Idioma do mic, "Você" (Apple Speech on-device). Padrão: o do `config.toml`, senão pt-BR.
    #[arg(long, value_name = "LOCALE")]
    pub lang: Option<String>,
    /// Idioma do áudio do sistema, "Remoto". Padrão: o do `config.toml`, senão o mesmo do mic.
    #[arg(long, value_name = "LOCALE")]
    pub lang_remote: Option<String>,
    /// Grava só o áudio, sem transcrever.
    #[arg(long)]
    pub no_transcribe: bool,
    /// Não descarta as falas do mic que são só o alto-falante vazando (sem fone). No
    /// `--mic-only` o gate nunca roda.
    #[arg(long, conflicts_with = "bleed_gate")]
    pub no_bleed_gate: bool,
    /// Liga o bleed gate mesmo que o `config.toml` o desligue.
    #[arg(long)]
    pub bleed_gate: bool,
    /// Bleed gate: razão `mic_rms / sistema_rms` abaixo da qual a fala do mic é eco.
    #[arg(long, default_value_t = DEFAULT_RATIO, value_name = "RAZÃO", value_parser = parse_bleed_ratio)]
    pub bleed_ratio: f32,
    /// Encerra sozinho depois destes segundos.
    #[arg(long, value_name = "SEGUNDOS")]
    pub duration: Option<u64>,
    /// Etiquetas da sessão (repetível).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
}

/// `--bleed-gate`/`--no-bleed-gate`; sem nenhum, decide o `config.toml`.
fn bleed_gate_flag(on: bool, off: bool) -> Option<bool> {
    (on || off).then_some(on)
}

impl RecordArgs {
    // Sem `macos-live`, o `record` só devolve erro.
    #[cfg(any(test, all(target_os = "macos", feature = "macos-live")))]
    fn overrides(&self) -> Overrides {
        Overrides {
            language: self.lang.clone(),
            language_remote: self.lang_remote.clone(),
            mic_device: self.mic.clone(),
            bleed_gate: bleed_gate_flag(self.bleed_gate, self.no_bleed_gate),
        }
    }
}

impl TranscribeArgs {
    fn overrides(&self) -> Overrides {
        Overrides {
            language: self.lang.clone(),
            language_remote: self.lang_remote.clone(),
            mic_device: None,
            bleed_gate: bleed_gate_flag(self.bleed_gate, self.no_bleed_gate),
        }
    }
}

impl Command {
    /// Comandos que pedem (ou consultam) permissões do TCC (microfone, áudio do sistema, fala). O
    /// `speech status` pede a permissão de fala quando ela ainda está `NotDetermined` (T34) e só
    /// consulta com `--no-prompt`; o `speech install` só consulta. Nos dois casos o status da
    /// permissão é o do processo responsável: sem o relançamento, ele leria (ou pediria) o do
    /// terminal.
    fn needs_tcc(&self) -> bool {
        cfg!(all(target_os = "macos", feature = "macos-live"))
            && match self {
                Self::Record(_) | Self::Speech(_) => true,
                // O Whisper roda num worker local: não pede microfone nem fala.
                Self::Transcribe { args, .. } => args.engine == EngineArg::Apple,
                _ => false,
            }
    }

    /// Nome do comando para o log: nunca os argumentos (termos de busca, títulos, caminhos).
    fn log_name(&self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Doctor => "doctor",
            Self::Sessions { .. } => "sessions",
            Self::Search { .. } => "search",
            Self::Record(_) => "record",
            Self::Transcribe { .. } => "transcribe",
            Self::Models(_) => "models",
            Self::Speech(_) => "speech",
        }
    }
}

fn resolve_paths() -> WorkspacePaths {
    logging::workspace_paths_from_env()
}

/// Lê o `config.toml` e mostra os avisos no stderr (o `--json` do stdout fica limpo).
fn load_config(paths: &WorkspacePaths, overrides: &Overrides) -> CoreConfig {
    let config = config::load(paths, overrides);
    for warning in &config.warnings {
        eprintln!("⚠ {warning}");
    }
    config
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

/// Saída legível do `doctor`.
fn doctor_lines(report: &RecoveryReport) -> Vec<String> {
    let mut lines = vec![
        format!(
            "Temporários órfãos removidos: {}",
            report.temp_files_cleaned
        ),
        format!(
            "Áudios .part reparados:       {}",
            report.audio_headers_repaired
        ),
        format!(
            "Sessões interrompidas fechadas: {}",
            report.interrupted_sessions_recovered
        ),
        format!(
            "Sessões reindexadas do disco: {}",
            report.orphaned_sessions_reindexed
        ),
    ];
    for p in &report.sessions_in_use {
        lines.push(format!(
            "  ⏺ em uso (gravando ou transcrevendo), não foi tocada: {}",
            p.display()
        ));
    }
    for p in &report.skipped_active_parts {
        lines.push(format!(
            "  ⏺ áudio gravado há pouco, não foi tocado (se nada está gravando, rode de novo em \
             30 s): {}",
            p.display()
        ));
    }
    for p in &report.unrecoverable_parts {
        lines.push(format!(
            "  ⚠ não recuperável (mantido intacto): {}",
            p.display()
        ));
    }
    for f in &report.failed_sessions {
        lines.push(format!(
            "  ✗ sessão não recuperada: {} ({})",
            f.session_dir.display(),
            f.error
        ));
    }
    lines
}

/// O detector de fala no `doctor`.
#[cfg(all(target_os = "macos", feature = "macos-live"))]
use kage_core_cli::live::vad_report;

#[cfg(not(all(target_os = "macos", feature = "macos-live")))]
fn vad_report(_: &CoreConfig) -> (Vec<String>, serde_json::Value) {
    (
        vec!["Detector de fala: energia (este build não inclui o Silero)".to_string()],
        serde_json::json!({ "engine": "energy", "onnxruntime": null }),
    )
}

async fn run(cli: Cli, paths: WorkspacePaths) -> Result<(), Box<dyn Error>> {
    let store = SqliteSessionStore::open(paths.clone())?;

    match cli.command {
        #[cfg(all(target_os = "macos", feature = "macos-live"))]
        Command::Record(args) => {
            let config = load_config(&paths, &args.overrides());
            record::run(store, args, config, cli.json).await?
        }
        #[cfg(not(all(target_os = "macos", feature = "macos-live")))]
        Command::Record(_) => {
            return Err(
                "este kage-core foi compilado sem captura de áudio; no macOS, use \
                        `cargo build -p kage-core-cli --features macos-live`"
                    .into(),
            )
        }
        Command::Transcribe { path, args } => {
            let config = load_config(&paths, &args.overrides());
            let store = Arc::new(store);
            run_transcribe(store, &paths.models_dir, path, args, config, cli.json).await?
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
        #[cfg(all(target_os = "macos", feature = "macos-live"))]
        Command::Speech(args) => run_speech(args.action, cli.json).await?,
        #[cfg(not(all(target_os = "macos", feature = "macos-live")))]
        Command::Speech(args) => {
            return Err(format!(
                "{}: este kage-core foi compilado sem Apple Speech; no macOS, use \
                 `cargo build -p kage-core-cli --features macos-live`",
                args.action.locale()
            )
            .into())
        }
        Command::Status => {
            let stats = store.stats().await?;
            let runtime =
                OsBaseDirs::detect().map(|os| AppRuntimeDirs::from_workspace(&paths, &os));
            let config = config::load(&paths, &Overrides::default());
            if cli.json {
                return print_json(&serde_json::json!({
                    "mode": format!("{:?}", paths.mode),
                    "root_dir": paths.root_dir,
                    "sqlite_path": paths.sqlite_path,
                    "config_file": runtime.as_ref().map(AppRuntimeDirs::config_file),
                    "config": config.status_json(),
                    "logs_dir": runtime.as_ref().map(|r| r.logs_dir.clone()),
                    "stats": stats,
                }));
            }
            println!("kage-core (影声) — Core Headless CLI");
            println!("Modo:      {:?}", paths.mode);
            println!("Workspace: {}", paths.root_dir.display());
            println!("Índice:    {}", paths.sqlite_path.display());
            for line in config.status_lines() {
                println!("{line}");
            }
            if let Some(rt) = runtime {
                println!("Logs:      {}", rt.logs_dir.display());
            }
            println!(
                "Sessões: {} | Segmentos: {} | Gravando: {}",
                stats.sessions, stats.segments, stats.recording
            );
        }
        Command::Doctor => {
            let report = store.recover_on_startup().await?;
            let (vad_lines, vad) = vad_report(&config::load(&paths, &Overrides::default()));
            if cli.json {
                let mut json = serde_json::to_value(&report).map_err(StorageError::from)?;
                json["vad"] = vad;
                return print_json(&json);
            }
            for line in doctor_lines(&report).iter().chain(&vad_lines) {
                println!("{line}");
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

/// `--channel` do `transcribe` (`None` = não informado).
fn parse_channel(channel: Option<&str>) -> Result<Option<AudioChannelSource>, String> {
    match channel {
        None => Ok(None),
        Some("mic") => Ok(Some(AudioChannelSource::LocalMic)),
        Some("system") => Ok(Some(AudioChannelSource::SystemAudio)),
        Some(other) => Err(format!("--channel inválido: `{other}` (use mic|system)")),
    }
}

/// Opções do Whisper (`None` com `--engine apple`). `--model` e `--worker` só valem com
/// `--engine whisper`.
fn whisper_options(
    args: &TranscribeArgs,
    models_dir: &Path,
) -> Result<Option<WhisperOptions>, String> {
    match args.engine {
        EngineArg::Whisper => Ok(Some(WhisperOptions {
            models_dir: models_dir.to_path_buf(),
            model: args.model.clone(),
            worker: args.worker.clone(),
        })),
        EngineArg::Apple if args.model.is_some() || args.worker.is_some() => {
            Err("`--model` e `--worker` só valem com `--engine whisper`".to_string())
        }
        EngineArg::Apple => Ok(None),
    }
}

/// Caminhos do Silero para o [`transcribe_vads`], que vai ao Whisper como `fn` (sem captura).
/// Definido uma vez, no início do `transcribe`.
static TRANSCRIBE_VAD_PATHS: OnceLock<Option<VadPaths>> = OnceLock::new();

/// VAD do `transcribe`: Silero (se encontrado) ou energia com `macos-live`; energia nos outros
/// builds.
fn transcribe_vads(sources: &[AudioChannelSource]) -> ChannelVads {
    #[cfg(all(target_os = "macos", feature = "macos-live"))]
    {
        let paths = TRANSCRIBE_VAD_PATHS.get().and_then(Option::as_ref);
        kage_core_cli::transcribe::make_vads(sources, paths)
    }
    #[cfg(not(all(target_os = "macos", feature = "macos-live")))]
    {
        transcription::energy_vads(sources)
    }
}

/// `kage-core transcribe <arquivo>|--session <id> [--engine apple|whisper]`.
async fn run_transcribe(
    store: Arc<dyn SessionStore>,
    models_dir: &Path,
    path: Option<PathBuf>,
    args: TranscribeArgs,
    config: CoreConfig,
    json: bool,
) -> Result<(), Box<dyn Error>> {
    let vad_paths = TRANSCRIBE_VAD_PATHS
        .get_or_init(|| config.vad_paths())
        .as_ref();
    let mono = parse_channel(args.channel.as_deref())?;
    let whisper = whisper_options(&args, models_dir)?;
    let languages = config.languages();
    let bleed_gate = BleedGateConfig::from_flags(!config.bleed_gate.value, args.bleed_ratio)?;
    match (path, args.session) {
        (Some(input), None) => {
            let ta = transcription::TranscribeArgs {
                input,
                title: args.title,
                tags: args.tags,
                languages,
                channel: mono.unwrap_or(AudioChannelSource::SystemAudio),
                bleed_gate,
            };
            match &whisper {
                Some(options) => {
                    transcription::whisper::run_file(store, ta, options, transcribe_vads, json)
                        .await?;
                }
                None => apple_file(store, ta, vad_paths, json).await?,
            }
        }
        (None, Some(session)) => {
            let ra = transcription::RetranscribeArgs {
                session,
                languages,
                channel: mono,
                bleed_gate,
            };
            match &whisper {
                Some(options) => {
                    transcription::whisper::run_session(store, ra, options, transcribe_vads, json)
                        .await?;
                }
                None => apple_session(store, ra, vad_paths, json).await?,
            }
        }
        // O `clap` já recusa os dois juntos e a falta dos dois; isto é só defesa.
        _ => return Err("use um arquivo de áudio ou `--session <id>` (não os dois)".into()),
    }
    Ok(())
}

#[cfg(all(target_os = "macos", feature = "macos-live"))]
async fn apple_file(
    store: Arc<dyn SessionStore>,
    args: transcription::TranscribeArgs,
    vad_paths: Option<&VadPaths>,
    json: bool,
) -> Result<(), Box<dyn Error>> {
    kage_core_cli::transcribe::run(store, args, vad_paths, json).await?;
    Ok(())
}

#[cfg(all(target_os = "macos", feature = "macos-live"))]
async fn apple_session(
    store: Arc<dyn SessionStore>,
    args: transcription::RetranscribeArgs,
    vad_paths: Option<&VadPaths>,
    json: bool,
) -> Result<(), Box<dyn Error>> {
    kage_core_cli::transcribe::run_session(store, args, vad_paths, json).await?;
    Ok(())
}

/// Sem `macos-live`, só o Whisper transcreve.
#[cfg(not(all(target_os = "macos", feature = "macos-live")))]
const NO_APPLE_SPEECH: &str = "este kage-core foi compilado sem Apple Speech; use `--engine \
                               whisper` ou, no macOS, compile com `cargo build -p kage-core-cli \
                               --features macos-live`";

#[cfg(not(all(target_os = "macos", feature = "macos-live")))]
async fn apple_file(
    _: Arc<dyn SessionStore>,
    _: transcription::TranscribeArgs,
    _: Option<&VadPaths>,
    _: bool,
) -> Result<(), Box<dyn Error>> {
    Err(NO_APPLE_SPEECH.into())
}

#[cfg(not(all(target_os = "macos", feature = "macos-live")))]
async fn apple_session(
    _: Arc<dyn SessionStore>,
    _: transcription::RetranscribeArgs,
    _: Option<&VadPaths>,
    _: bool,
) -> Result<(), Box<dyn Error>> {
    Err(NO_APPLE_SPEECH.into())
}

/// `kage-core speech status|install <locale>` (Apple Speech; só no macOS com `macos-live`).
#[cfg(all(target_os = "macos", feature = "macos-live"))]
async fn run_speech(action: SpeechActionArgs, json: bool) -> Result<(), Box<dyn Error>> {
    use kage_core_cli::live::{self, PermissionPrompt, SpeechStatus};

    fn status_json(s: &SpeechStatus) -> serde_json::Value {
        serde_json::json!({
            "locale": s.locale,
            "authorization": format!("{:?}", s.authorization),
            "backend_env": s.requested.as_str(),
            "analyzer_available": s.probe.analyzer_available,
            "analyzer": format!("{:?}", s.probe.analyzer),
            "legacy": format!("{:?}", s.probe.legacy),
            "in_use": s.decision.ok().map(|b| b.as_str()),
            "ready": s.is_ready(),
            "reason": s.decision.err().map(|r| format!("{r:?}")),
        })
    }

    // As consultas, o pedido de permissão e o download bloqueiam (a ponte espera o Swift): fora
    // das threads do runtime. No `--json`, o aviso do pedido vai para o stderr.
    let query = |locale: String, prompt: PermissionPrompt| async move {
        tokio::task::spawn_blocking(move || {
            SpeechStatus::query(&locale, prompt, |m| {
                if json {
                    eprintln!("{m}");
                } else {
                    println!("{m}");
                }
            })
        })
        .await
        .map_err(|e| e.to_string())?
    };
    let locale = action.locale().to_string();
    match action {
        SpeechActionArgs::Status { no_prompt, .. } => {
            let prompt = if no_prompt {
                PermissionPrompt::Never
            } else {
                PermissionPrompt::IfUndetermined
            };
            let status = query(locale, prompt).await?;
            if json {
                return print_json(&status_json(&status));
            }
            for line in status.lines() {
                println!("{line}");
            }
        }
        SpeechActionArgs::Install { .. } => {
            if !json {
                println!(
                    "Instalando os assets do SpeechAnalyzer para {locale} (pode baixar centenas \
                     de MB e levar minutos)…"
                );
            }
            let target = locale.clone();
            tokio::task::spawn_blocking(move || live::install_speech_assets(&target))
                .await
                .map_err(|e| e.to_string())??;
            let status = query(locale, PermissionPrompt::Never).await?;
            if json {
                return print_json(&serde_json::json!({
                    "installed": true,
                    "status": status_json(&status),
                }));
            }
            println!("✓ assets instalados");
            for line in status.lines() {
                println!("{line}");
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
    // Depois do relançamento do TCC (só o processo que roda o comando abre o log). Falha ao abrir
    // o diretório de logs só gera um aviso: o comando segue.
    let paths = resolve_paths();
    logging::init(&log_options(&cli, &paths));
    let command_log = CommandLog::start(cli.command.log_name());
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            command_log.finish(Some(&err));
            eprintln!("kage-core: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cli, paths)) {
        Ok(()) => {
            command_log.finish(None);
            ExitCode::SUCCESS
        }
        Err(err) => {
            command_log.finish(Some(&err));
            eprintln!("kage-core: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Log em `AppRuntimeDirs.logs_dir` (o mesmo diretório que o `status` mostra).
fn log_options(cli: &Cli, paths: &WorkspacePaths) -> LogOptions {
    LogOptions::new("kage-core", logging::logs_dir_for(paths))
        .verbosity(cli.verbose)
        .rust_log(logging::rust_log_from_env())
}

#[cfg(test)]
mod tests {
    use kage_core_bus::AudioChannelSource;
    use kage_core_cli::recording::ChannelLanguages;

    use super::*;

    /// Configuração sem `config.toml` nem variáveis de ambiente.
    fn without_file(overrides: Overrides) -> CoreConfig {
        let paths = WorkspacePaths::from_root(
            kage_core_storage::RuntimeMode::Portable,
            PathBuf::from("/kage-workspace-inexistente"),
        );
        config::load_with(&paths, None, &|_| None, &overrides)
    }

    fn record(args: &[&str]) -> RecordArgs {
        let argv = ["kage-core", "record"].iter().chain(args);
        match Cli::try_parse_from(argv).unwrap().command {
            Command::Record(a) => a,
            _ => unreachable!("subcomando record"),
        }
    }

    fn transcribe(args: &[&str]) -> TranscribeArgs {
        let argv = ["kage-core", "transcribe", "a.flac"].iter().chain(args);
        match Cli::try_parse_from(argv).unwrap().command {
            Command::Transcribe { args, .. } => args,
            _ => unreachable!("subcomando transcribe"),
        }
    }

    #[test]
    fn the_doctor_shows_the_sessions_in_use() {
        let report = RecoveryReport {
            sessions_in_use: vec![PathBuf::from("/w/recordings/ao-vivo")],
            ..RecoveryReport::default()
        };
        let shown = |report: &RecoveryReport| {
            doctor_lines(report)
                .iter()
                .any(|l| l.contains("em uso") && l.ends_with("/w/recordings/ao-vivo"))
        };
        assert!(shown(&report));
        assert!(!shown(&RecoveryReport::default()));
    }

    #[test]
    fn record_mic_follows_the_system_default_unless_told_otherwise() {
        let mic = |args: &[&str]| without_file(record(args).overrides()).mic_device.value;
        assert_eq!(mic(&[]), MicDeviceSelection::SystemDefault);
        assert_eq!(
            mic(&["--mic", "default"]),
            MicDeviceSelection::SystemDefault
        );
        assert_eq!(mic(&["--mic", "auto"]), MicDeviceSelection::Auto);
        assert_eq!(
            mic(&["--mic", "BuiltInMicrophoneDevice"]),
            MicDeviceSelection::Uid("BuiltInMicrophoneDevice".into())
        );
    }

    #[test]
    fn record_lang_remote_defaults_to_lang() {
        let languages = |args: &[&str]| without_file(record(args).overrides()).languages();
        assert_eq!(languages(&[]), ChannelLanguages::uniform("pt-BR"));
        assert_eq!(
            languages(&["--lang", "en-US"]),
            ChannelLanguages::uniform("en-US")
        );

        let langs = languages(&["--lang", "pt-BR", "--lang-remote", "en-US"]);
        assert_eq!(langs.for_channel(AudioChannelSource::LocalMic), "pt-BR");
        assert_eq!(langs.for_channel(AudioChannelSource::SystemAudio), "en-US");
    }

    #[test]
    fn transcribe_accepts_lang_remote() {
        let a = transcribe(&["--lang-remote", "ja-JP"]);
        assert_eq!(
            without_file(a.overrides()).languages(),
            ChannelLanguages::new("pt-BR", Some("ja-JP".into()))
        );
    }

    #[test]
    fn bleed_gate_is_on_by_default_and_can_be_turned_off() {
        let a = record(&[]);
        assert_eq!(a.bleed_ratio, DEFAULT_RATIO);
        assert_eq!(a.overrides().bleed_gate, None, "decide o config.toml");
        let on = without_file(a.overrides()).bleed_gate.value;
        let gate = BleedGateConfig::from_flags(!on, a.bleed_ratio).unwrap();
        assert_eq!(gate, Some(BleedGateConfig::default()));

        let a = record(&["--no-bleed-gate"]);
        let on = without_file(a.overrides()).bleed_gate.value;
        assert_eq!(BleedGateConfig::from_flags(!on, a.bleed_ratio), Ok(None));

        let gate = |args: &[&str]| transcribe(args).overrides().bleed_gate;
        assert_eq!(gate(&["--no-bleed-gate"]), Some(false));
        assert_eq!(gate(&["--bleed-gate"]), Some(true));
        assert_eq!(gate(&[]), None);
        assert_eq!(record(&["--bleed-gate"]).overrides().bleed_gate, Some(true));
        for command in [&["record"][..], &["transcribe", "a.flac"]] {
            let argv = ["kage-core"]
                .iter()
                .chain(command)
                .chain(&["--bleed-gate", "--no-bleed-gate"]);
            assert!(Cli::try_parse_from(argv).is_err(), "{command:?}");
        }
    }

    #[test]
    fn verbose_flag_counts_and_is_global() {
        let cli = Cli::try_parse_from(["kage-core", "status"]).unwrap();
        assert_eq!(cli.verbose, 0);
        let cli = Cli::try_parse_from(["kage-core", "-vv", "status"]).unwrap();
        assert_eq!(cli.verbose, 2);
        let cli = Cli::try_parse_from(["kage-core", "search", "x", "--verbose"]).unwrap();
        assert_eq!(cli.verbose, 1);
    }

    #[test]
    fn logs_go_to_the_logs_dir_shown_by_status() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = WorkspacePaths::from_root(
            kage_core_storage::RuntimeMode::Portable,
            tmp.path().to_path_buf(),
        );
        let cli = Cli::try_parse_from(["kage-core", "-v", "status"]).unwrap();
        let options = log_options(&cli, &paths);
        assert_eq!(options.app, "kage-core");
        assert_eq!(options.verbosity, 1);
        let status_logs_dir =
            OsBaseDirs::detect().map(|os| AppRuntimeDirs::from_workspace(&paths, &os).logs_dir);
        assert_eq!(options.logs_dir, status_logs_dir);
        if let Some(dir) = options.logs_dir {
            assert_eq!(dir, paths.system_dir.join("logs"), "modo portátil");
        }
    }

    #[test]
    fn command_log_never_records_search_terms() {
        let tmp = tempfile::tempdir().unwrap();
        let cli =
            Cli::try_parse_from(["kage-core", "search", "pauta-sigilosa", "orçamento"]).unwrap();
        let options = LogOptions::new("kage-core", Some(tmp.path().join("logs")));
        let (dispatch, init) = logging::build(&options);
        tracing::dispatcher::with_default(&dispatch, || {
            CommandLog::start(cli.command.log_name()).finish(None);
        });
        let content = std::fs::read_to_string(init.log_file.unwrap()).unwrap();
        assert!(content.contains(r#""command":"search""#), "{content}");
        assert!(!content.contains("pauta-sigilosa") && !content.contains("orçamento"));
    }

    /// `kage-core transcribe <argv...>`: o arquivo (se houver) e os argumentos.
    fn try_transcribe(argv: &[&str]) -> Result<(Option<PathBuf>, TranscribeArgs), clap::Error> {
        let argv = ["kage-core", "transcribe"].iter().chain(argv);
        match Cli::try_parse_from(argv)?.command {
            Command::Transcribe { path, args } => Ok((path, args)),
            _ => unreachable!("subcomando transcribe"),
        }
    }

    fn speech(args: &[&str]) -> Result<SpeechActionArgs, clap::Error> {
        let argv = ["kage-core", "speech"].iter().chain(args);
        match Cli::try_parse_from(argv)?.command {
            Command::Speech(a) => Ok(a.action),
            _ => unreachable!("subcomando speech"),
        }
    }

    #[test]
    fn transcribe_session_takes_the_file_options_but_not_the_file() {
        let (path, a) = try_transcribe(&[
            "--session",
            "1a2b3c4d",
            "--lang",
            "en-US",
            "--lang-remote",
            "ja-JP",
            "--channel",
            "mic",
            "--no-bleed-gate",
            "--bleed-ratio",
            "0.3",
        ])
        .unwrap();
        assert_eq!(path, None);
        assert_eq!(a.session.as_deref(), Some("1a2b3c4d"));
        assert_eq!(
            (a.lang.as_deref(), a.lang_remote.as_deref()),
            (Some("en-US"), Some("ja-JP"))
        );
        assert_eq!(a.channel.as_deref(), Some("mic"));
        assert!(a.no_bleed_gate);
        assert_eq!(a.bleed_ratio, 0.3);

        // Sem `--channel`, nada é presumido aqui (arquivo: `system`; sessão: o canal anterior).
        let (path, a) = try_transcribe(&["a.flac"]).unwrap();
        assert_eq!(path, Some(PathBuf::from("a.flac")));
        assert_eq!((a.session, a.channel), (None, None));
    }

    #[test]
    fn transcribe_file_and_session_are_mutually_exclusive() {
        use clap::error::ErrorKind;
        let err = try_transcribe(&["a.flac", "--session", "1a2b"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{err}");
        let err = try_transcribe(&[]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument, "{err}");
        // Título e etiquetas são da sessão nova: não valem na retranscrição.
        for extra in [["--title", "x"], ["--tag", "y"]] {
            let argv = ["--session", "1a2b", extra[0], extra[1]];
            let err = try_transcribe(&argv).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{extra:?}: {err}");
        }
    }

    #[test]
    fn speech_install_and_status_take_a_locale() {
        assert_eq!(
            speech(&["install", "pt-BR"]).unwrap(),
            SpeechActionArgs::Install {
                locale: "pt-BR".into()
            }
        );
        assert_eq!(
            speech(&["status", "en-US"]).unwrap(),
            SpeechActionArgs::Status {
                locale: "en-US".into(),
                no_prompt: false,
            }
        );
        assert_eq!(
            speech(&["status", "--no-prompt", "pt-BR"]).unwrap(),
            SpeechActionArgs::Status {
                locale: "pt-BR".into(),
                no_prompt: true,
            },
            "--no-prompt só consulta"
        );
        assert!(
            speech(&["install", "--no-prompt", "pt-BR"]).is_err(),
            "--no-prompt é só do status"
        );
        assert_eq!(
            speech(&["status", "zh-Hans-CN"]).unwrap().locale(),
            "zh-Hans-CN"
        );
        assert_eq!(speech(&["install", " ja_JP "]).unwrap().locale(), "ja_JP");
        let cli =
            Cli::try_parse_from(["kage-core", "--json", "speech", "status", "pt-BR"]).unwrap();
        assert!(cli.json, "--json vale no speech");
        assert_eq!(cli.command.log_name(), "speech", "o log não leva o idioma");
    }

    #[test]
    fn speech_rejects_missing_or_invalid_locales_and_unknown_actions() {
        for bad in [
            &["install"][..],
            &["status"],
            &[],
            &["install", ""],
            &["install", "pt BR"],
            &["status", "../etc"],
            &["install", "-x"],
            &["status", "1pt"],
            &["download", "pt-BR"],
        ] {
            assert!(speech(bad).is_err(), "{bad:?}");
        }
        assert!(parse_locale(&"a".repeat(36)).is_err(), "teto de tamanho");
    }

    #[test]
    fn speech_commands_relaunch_for_tcc_only_with_apple_speech() {
        let cli = Cli::try_parse_from(["kage-core", "speech", "status", "pt-BR"]).unwrap();
        assert_eq!(
            cli.command.needs_tcc(),
            cfg!(all(target_os = "macos", feature = "macos-live")),
            "o status da permissão é o do processo responsável"
        );
    }

    #[test]
    fn transcribe_engine_defaults_to_apple_and_whisper_takes_model_and_worker() {
        let a = transcribe(&[]);
        assert_eq!(
            (a.engine, a.model.as_deref(), a.worker.as_deref()),
            (EngineArg::Apple, None, None)
        );
        assert_eq!(whisper_options(&a, Path::new("/m")), Ok(None));

        let (_, a) = try_transcribe(&[
            "--session",
            "1a2b",
            "--engine",
            "whisper",
            "--model",
            "whisper-tiny",
            "--worker",
            "/opt/kage-worker-stt",
            "--lang-remote",
            "en-US",
        ])
        .unwrap();
        assert_eq!(a.engine, EngineArg::Whisper);
        assert_eq!(
            whisper_options(&a, Path::new("/m")),
            Ok(Some(WhisperOptions {
                models_dir: PathBuf::from("/m"),
                model: Some("whisper-tiny".into()),
                worker: Some(PathBuf::from("/opt/kage-worker-stt")),
            }))
        );
        // Sem `--model`, o padrão do catálogo fica com o `transcription::whisper`.
        let a = transcribe(&["--engine", "whisper"]);
        assert_eq!(
            whisper_options(&a, Path::new("/m")).unwrap().unwrap().model,
            None
        );

        assert!(try_transcribe(&["a.flac", "--engine", "vosk"]).is_err());
        // `--model`/`--worker` não valem com o Apple Speech.
        for extra in [["--model", "whisper-tiny"], ["--worker", "/x"]] {
            let a = transcribe(&extra);
            let err = whisper_options(&a, Path::new("/m")).unwrap_err();
            assert!(err.contains("--engine whisper"), "{err}");
        }
    }

    #[test]
    fn whisper_never_relaunches_for_tcc() {
        let parse = |argv: &[&str]| {
            let argv = ["kage-core", "transcribe", "a.flac"].iter().chain(argv);
            Cli::try_parse_from(argv).unwrap()
        };
        assert!(!parse(&["--engine", "whisper"]).command.needs_tcc());
        assert_eq!(
            parse(&[]).command.needs_tcc(),
            cfg!(all(target_os = "macos", feature = "macos-live")),
            "o Apple Speech pede a permissão de fala"
        );
    }

    #[test]
    fn channel_flag_accepts_mic_or_system() {
        assert_eq!(parse_channel(None), Ok(None));
        assert_eq!(
            parse_channel(Some("mic")),
            Ok(Some(AudioChannelSource::LocalMic))
        );
        assert_eq!(
            parse_channel(Some("system")),
            Ok(Some(AudioChannelSource::SystemAudio))
        );
        assert!(parse_channel(Some("both"))
            .unwrap_err()
            .contains("mic|system"));
    }

    #[test]
    fn bleed_ratio_is_configurable_and_validated() {
        assert_eq!(record(&["--bleed-ratio", "0.4"]).bleed_ratio, 0.4);
        assert_eq!(transcribe(&["--bleed-ratio", "0.1"]).bleed_ratio, 0.1);
        for bad in ["0", "-1", "abc"] {
            let argv = ["kage-core", "record", "--bleed-ratio", bad];
            assert!(Cli::try_parse_from(argv).is_err(), "{bad}");
        }
    }
}
