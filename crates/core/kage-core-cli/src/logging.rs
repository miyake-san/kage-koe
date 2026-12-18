//! Logs estruturados com redação de segredos (T19; RFC 06 §5.2 e ameaça T3).
//!
//! - **Arquivo:** um objeto JSON por linha em `AppRuntimeDirs.logs_dir`, no arquivo
//!   `<app>.<AAAA-MM-DD>.jsonl` (data em UTC). A rotação é diária e cada app guarda no máximo
//!   [`DEFAULT_MAX_FILES`] arquivos; os mais antigos são apagados ao abrir um arquivo novo.
//! - **stderr:** saída legível só com `-v` (`-vv` = debug, `-vvv` = trace) ou com `RUST_LOG`.
//! - **Redação:** toda mensagem e todo campo, de evento ou de span, passa por [`redact_field`]
//!   *antes* de virar texto. Por isso o formato (JSON e legível) é próprio, não o `fmt` do
//!   `tracing-subscriber`: a redação acontece campo a campo, com o nome do campo à mão.
//! - **Falha não derruba o comando:** se o diretório de logs não abre, o log cai para o stderr
//!   (nível `warn` para cima) com um aviso, e o comando segue.
//!
//! **Convenção (critério 5 da T19):** nada de conteúdo de transcrição ou de áudio nos logs. Só
//! ids, tempos, contagens e nomes de comando; argumentos livres (termos de busca, títulos) também
//! ficam de fora.

use std::borrow::Cow;
use std::fmt::{self, Write as _};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use chrono::{NaiveDate, SecondsFormat, Utc};
use kage_core_storage::{effective_exe_dir, AppRuntimeDirs, OsBaseDirs, WorkspacePaths};
use regex::{Captures, Regex};
use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Dispatch, Event, Level, Subscriber};
use tracing_subscriber::filter::{EnvFilter, LevelFilter};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::Registry;

/// Texto que substitui qualquer segredo reconhecido.
pub const REDACTED: &str = "[REDACTED]";

/// Teto de arquivos de log por app (com rotação diária, ~2 semanas de histórico).
pub const DEFAULT_MAX_FILES: usize = 14;

/// Extensão dos arquivos de log (um objeto JSON por linha).
pub const LOG_EXTENSION: &str = "jsonl";

// ---------------------------------------------------------------------------------------------
// Redação
// ---------------------------------------------------------------------------------------------

/// Credenciais embutidas numa URL (`https://usuario:senha@host`).
static URL_USERINFO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b([a-z][a-z0-9+.\-]*://)[^/\s:@"'\\]+:[^/\s@"'\\]+@"#)
        .expect("regex de userinfo válida")
});

/// Cabeçalhos HTTP de autenticação, em qualquer forma (`Authorization: …`, `"x-api-key":"…"`,
/// `x-goog-api-key=…`, inclusive com aspas escapadas de um `Debug`). O valor pode ter um
/// esquema (`Bearer`, `Basic`) antes do token.
static AUTH_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b(proxy-authorization|authorization|x-goog-api-key|x-api-key|api-key)(\\?["']?\s*[:=]\s*\\?["']?)((?:[a-z]+[ \t]+)?[^\s"'\\,;}\]]+)"#,
    )
    .expect("regex de cabeçalho válida")
});

/// `Bearer <token>` / `Basic <credencial>` soltos no texto.
static AUTH_SCHEME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(bearer|basic)[ \t]+[A-Za-z0-9\-._~+/]{8,}=*")
        .expect("regex de esquema válida")
});

/// Chaves com prefixo conhecido: Anthropic (`sk-ant-`), OpenAI (`sk-`, `sk-proj-`), Google
/// (`AIza`), GitHub (`ghp_`, `github_pat_`), Slack (`xox?-`), AWS (`AKIA`), Hugging Face (`hf_`)
/// e JWTs (`eyJ….….…`).
static PREFIXED_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\bsk-ant-[A-Za-z0-9_\-]{8,}",
        r"|\bsk-[A-Za-z0-9_\-]{16,}",
        r"|\bAIza[0-9A-Za-z_\-]{30,}",
        r"|\bgh[pousr]_[A-Za-z0-9]{30,}",
        r"|\bgithub_pat_[A-Za-z0-9_]{30,}",
        r"|\bxox[abprs]-[A-Za-z0-9\-]{10,}",
        r"|\bAKIA[0-9A-Z]{16}\b",
        r"|\bhf_[A-Za-z0-9]{30,}",
        r"|\beyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}",
    ))
    .expect("regex de prefixos válida")
});

/// `nome=valor` / `"nome": "valor"` dentro de um texto livre, com `nome` sensível.
static NAMED_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)([A-Za-z0-9_.\-]*(?:key|token|secret|password|passwd)[A-Za-z0-9_.\-]*)(\\?["']?\s*[:=]\s*\\?["']?)([^\s"'\\,;&}\])]+)"#,
    )
    .expect("regex de campo nomeado válida")
});

/// O nome de campo sugere um segredo (`key`, `token`, `secret`, `password`, `passwd`).
pub fn is_sensitive_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["key", "token", "secret", "password", "passwd"]
        .iter()
        .any(|needle| name.contains(needle))
}

/// Nomes em que qualquer valor que não seja um escalar simples é segredo.
fn is_password_like(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["secret", "password", "passwd"]
        .iter()
        .any(|needle| name.contains(needle))
}

/// `true`, `false`, `null`, `none` ou um número: não é segredo nem num campo `password`.
fn is_plain_scalar(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "none"
    ) || value.parse::<f64>().is_ok()
}

/// Entropia de Shannon em bits por caractere.
fn shannon_entropy(value: &str) -> f64 {
    let mut counts = std::collections::HashMap::<char, usize>::new();
    let mut total = 0usize;
    for c in value.chars() {
        *counts.entry(c).or_default() += 1;
        total += 1;
    }
    if total == 0 {
        return 0.0;
    }
    let total = total as f64;
    counts
        .values()
        .map(|&n| {
            let p = n as f64 / total;
            -p * p.log2()
        })
        .sum()
}

/// Valor longo (≥ 16 caracteres), com ao menos 2 classes de caractere e entropia ≥ 3 bits/char.
pub fn is_high_entropy(value: &str) -> bool {
    if value.chars().count() < 16 {
        return false;
    }
    let classes = [
        value.chars().any(|c| c.is_ascii_lowercase()),
        value.chars().any(|c| c.is_ascii_uppercase()),
        value.chars().any(|c| c.is_ascii_digit()),
        value.chars().any(|c| !c.is_ascii_alphanumeric()),
    ]
    .iter()
    .filter(|&&present| present)
    .count();
    classes >= 2 && shannon_entropy(value) >= 3.0
}

/// Decide se `value`, num campo chamado `name` (já sabido sensível), é um segredo.
fn is_secret_value(name: &str, value: &str) -> bool {
    let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
    // Vazio ou já redigido por uma regra anterior.
    if value.is_empty() || value.starts_with('[') {
        return false;
    }
    if is_password_like(name) {
        return !is_plain_scalar(value);
    }
    is_high_entropy(value)
}

fn replace_in_place(text: &mut Cow<'_, str>, re: &Regex, rep: impl regex::Replacer) {
    if let Cow::Owned(replaced) = re.replace_all(text, rep) {
        *text = Cow::Owned(replaced);
    }
}

/// Troca por [`REDACTED`] os padrões de segredo de um texto livre (mensagem ou valor de campo).
pub fn redact_text(text: &str) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(text);
    replace_in_place(&mut out, &URL_USERINFO, format!("${{1}}{REDACTED}@"));
    replace_in_place(&mut out, &AUTH_HEADER, format!("${{1}}${{2}}{REDACTED}"));
    replace_in_place(&mut out, &AUTH_SCHEME, format!("${{1}} {REDACTED}"));
    replace_in_place(&mut out, &PREFIXED_KEY, REDACTED);
    replace_in_place(&mut out, &NAMED_SECRET, |caps: &Captures<'_>| {
        if is_secret_value(&caps[1], &caps[3]) {
            format!("{}{}{REDACTED}", &caps[1], &caps[2])
        } else {
            caps[0].to_string()
        }
    });
    out
}

/// Redige o valor textual de um campo chamado `name`: o valor inteiro, se o nome for sensível e o
/// valor parecer segredo; senão, os padrões de [`redact_text`].
pub fn redact_field(name: &str, value: &str) -> String {
    if is_sensitive_name(name) && is_secret_value(name, value) {
        return REDACTED.to_string();
    }
    redact_text(value).into_owned()
}

// ---------------------------------------------------------------------------------------------
// Coleta de campos (eventos e spans)
// ---------------------------------------------------------------------------------------------

/// Campos já redigidos, na ordem em que chegaram.
#[derive(Debug, Default, Clone)]
struct Fields(Vec<(&'static str, Value)>);

impl Fields {
    fn push_text(&mut self, field: &Field, text: &str) {
        let name = field.name();
        self.0.push((name, Value::String(redact_field(name, text))));
    }

    fn take_message(&mut self) -> Option<String> {
        let at = self.0.iter().position(|(name, _)| *name == "message")?;
        match self.0.remove(at).1 {
            Value::String(text) => Some(text),
            other => Some(other.to_string()),
        }
    }
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.push_text(field, value);
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.push_text(field, &format!("{value:?}"));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.push_text(field, &value.to_string());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.push((field.name(), Value::from(value)));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.push((field.name(), Value::from(value)));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.0.push((field.name(), Value::from(value)));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.push((field.name(), Value::from(value)));
    }
}

/// Campos de um span, guardados nas extensões do `Registry`. O marcador `F` separa as cópias de
/// cada camada (arquivo e stderr), que gravam no mesmo span.
struct SpanFields<F> {
    fields: Fields,
    _format: PhantomData<fn() -> F>,
}

/// Um evento pronto para virar linha: tudo aqui já passou pela redação.
struct LogRecord<'a> {
    app: &'a str,
    level: &'a Level,
    target: &'a str,
    message: Option<String>,
    fields: Fields,
    spans: Vec<(&'static str, Fields)>,
}

// ---------------------------------------------------------------------------------------------
// Formatos
// ---------------------------------------------------------------------------------------------

trait LineFormat: 'static {
    fn format(record: &LogRecord<'_>) -> String;
}

/// Um objeto JSON por linha (arquivo).
struct JsonLines;

/// Texto legível (stderr).
struct Human;

fn fields_to_map(fields: &Fields) -> Map<String, Value> {
    fields
        .0
        .iter()
        .map(|(name, value)| ((*name).to_string(), value.clone()))
        .collect()
}

impl LineFormat for JsonLines {
    fn format(record: &LogRecord<'_>) -> String {
        let mut obj = Map::new();
        obj.insert(
            "ts".into(),
            Utc::now()
                .to_rfc3339_opts(SecondsFormat::Millis, true)
                .into(),
        );
        obj.insert("level".into(), record.level.as_str().into());
        obj.insert("app".into(), record.app.into());
        obj.insert("pid".into(), std::process::id().into());
        obj.insert("target".into(), record.target.into());
        if let Some(message) = &record.message {
            obj.insert("message".into(), message.clone().into());
        }
        if !record.fields.0.is_empty() {
            obj.insert(
                "fields".into(),
                Value::Object(fields_to_map(&record.fields)),
            );
        }
        if !record.spans.is_empty() {
            let spans = record
                .spans
                .iter()
                .map(|(name, fields)| {
                    let mut span = Map::new();
                    span.insert("name".into(), (*name).into());
                    if !fields.0.is_empty() {
                        span.insert("fields".into(), Value::Object(fields_to_map(fields)));
                    }
                    Value::Object(span)
                })
                .collect();
            obj.insert("spans".into(), Value::Array(spans));
        }
        Value::Object(obj).to_string()
    }
}

fn human_value(value: &Value) -> String {
    match value {
        Value::String(text) if !text.is_empty() && !text.contains(char::is_whitespace) => {
            text.clone()
        }
        Value::String(text) => format!("{text:?}"),
        other => other.to_string(),
    }
}

fn write_human_fields(out: &mut String, fields: &Fields) {
    let mut first = true;
    for (name, value) in &fields.0 {
        if !first {
            out.push(' ');
        }
        first = false;
        let _ = write!(out, "{name}={}", human_value(value));
    }
}

impl LineFormat for Human {
    fn format(record: &LogRecord<'_>) -> String {
        let mut out = format!(
            "{} {:>5} ",
            Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            record.level.as_str()
        );
        for (name, fields) in &record.spans {
            out.push_str(name);
            if !fields.0.is_empty() {
                out.push('{');
                write_human_fields(&mut out, fields);
                out.push('}');
            }
            out.push(':');
        }
        if !record.spans.is_empty() {
            out.push(' ');
        }
        let _ = write!(out, "{}:", record.target);
        if let Some(message) = &record.message {
            let _ = write!(out, " {message}");
        }
        if !record.fields.0.is_empty() {
            out.push(' ');
            write_human_fields(&mut out, &record.fields);
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Destinos
// ---------------------------------------------------------------------------------------------

/// Destino de linhas já formatadas e redigidas. Erros de escrita são engolidos: o log nunca
/// derruba o comando.
trait Sink: Send + Sync + 'static {
    fn write_line(&self, line: &str);
}

struct StderrSink;

impl Sink for StderrSink {
    fn write_line(&self, line: &str) {
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "{line}");
    }
}

type Clock = Box<dyn Fn() -> NaiveDate + Send + Sync>;

/// Arquivo `<app>.<AAAA-MM-DD>.jsonl` com rotação diária (UTC) e teto de arquivos.
struct RollingFile {
    dir: PathBuf,
    app: String,
    max_files: usize,
    clock: Clock,
    state: Mutex<FileState>,
}

struct FileState {
    date: NaiveDate,
    /// `None` se a reabertura na virada do dia falhou; tenta de novo na próxima virada.
    file: Option<File>,
}

/// Caminho do arquivo de log de `app` no dia `date`.
pub fn log_file_path(dir: &Path, app: &str, date: NaiveDate) -> PathBuf {
    dir.join(format!("{app}.{}.{LOG_EXTENSION}", date.format("%Y-%m-%d")))
}

/// Data de um nome `<app>.<AAAA-MM-DD>.jsonl`; `None` para qualquer outro arquivo (inclusive de
/// outra app, como `kage` × `kage-core`).
fn log_file_date(app: &str, file_name: &str) -> Option<NaiveDate> {
    let date = file_name
        .strip_prefix(app)?
        .strip_prefix('.')?
        .strip_suffix(LOG_EXTENSION)?
        .strip_suffix('.')?;
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

/// Apaga os arquivos de log mais antigos de `app` além de `keep` (nunca mexe em outros arquivos).
fn prune_old_logs(dir: &Path, app: &str, keep: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<(NaiveDate, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let date = log_file_date(app, entry.file_name().to_str()?)?;
            Some((date, entry.path()))
        })
        .collect();
    if logs.len() <= keep {
        return;
    }
    logs.sort();
    let excess = logs.len() - keep;
    for (_, path) in logs.into_iter().take(excess) {
        let _ = fs::remove_file(path);
    }
}

fn open_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

impl RollingFile {
    fn open(dir: &Path, app: &str, max_files: usize) -> io::Result<Self> {
        Self::open_with_clock(dir, app, max_files, Box::new(|| Utc::now().date_naive()))
    }

    fn open_with_clock(dir: &Path, app: &str, max_files: usize, clock: Clock) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let date = clock();
        let file = open_append(&log_file_path(dir, app, date))?;
        let max_files = max_files.max(1);
        prune_old_logs(dir, app, max_files);
        Ok(Self {
            dir: dir.to_path_buf(),
            app: app.to_string(),
            max_files,
            clock,
            state: Mutex::new(FileState {
                date,
                file: Some(file),
            }),
        })
    }

    fn current_path(&self) -> PathBuf {
        let date = self
            .state
            .lock()
            .map(|state| state.date)
            .unwrap_or_else(|poisoned| poisoned.into_inner().date);
        log_file_path(&self.dir, &self.app, date)
    }
}

impl Sink for RollingFile {
    fn write_line(&self, line: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let today = (self.clock)();
        if today != state.date {
            state.date = today;
            state.file = open_append(&log_file_path(&self.dir, &self.app, today)).ok();
            prune_old_logs(&self.dir, &self.app, self.max_files);
        }
        if let Some(file) = state.file.as_mut() {
            // Uma única escrita por linha: com `O_APPEND`, processos simultâneos (um `record` e um
            // `status`, por exemplo) não intercalam pedaços de linhas.
            let mut buf = String::with_capacity(line.len() + 1);
            buf.push_str(line);
            buf.push('\n');
            let _ = file.write_all(buf.as_bytes());
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Camada
// ---------------------------------------------------------------------------------------------

/// Camada que coleta e redige os campos e escreve uma linha por evento no destino.
struct RedactingLayer<F, K> {
    app: String,
    sink: K,
    _format: PhantomData<fn() -> F>,
}

impl<F: LineFormat, K: Sink> RedactingLayer<F, K> {
    fn new(app: &str, sink: K) -> Self {
        Self {
            app: app.to_string(),
            sink,
            _format: PhantomData,
        }
    }
}

impl<S, F, K> Layer<S> for RedactingLayer<F, K>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    F: LineFormat,
    K: Sink,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else {
            return;
        };
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        let mut extensions = span.extensions_mut();
        if extensions.get_mut::<SpanFields<F>>().is_none() {
            extensions.insert(SpanFields::<F> {
                fields,
                _format: PhantomData,
            });
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else {
            return;
        };
        let mut extensions = span.extensions_mut();
        if let Some(stored) = extensions.get_mut::<SpanFields<F>>() {
            values.record(&mut stored.fields);
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let message = fields.take_message();
        let spans = ctx
            .event_scope(event)
            .map(|scope| {
                scope
                    .from_root()
                    .map(|span| {
                        let fields = span
                            .extensions()
                            .get::<SpanFields<F>>()
                            .map(|stored| stored.fields.clone())
                            .unwrap_or_default();
                        (span.name(), fields)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let metadata = event.metadata();
        let record = LogRecord {
            app: &self.app,
            level: metadata.level(),
            target: metadata.target(),
            message,
            fields,
            spans,
        };
        self.sink.write_line(&F::format(&record));
    }
}

// ---------------------------------------------------------------------------------------------
// Inicialização
// ---------------------------------------------------------------------------------------------

/// Opções de [`init`]/[`build`].
#[derive(Debug, Clone)]
pub struct LogOptions {
    /// Nome da app (`kage-core`, `kage`): prefixo do arquivo e campo `app` de cada linha.
    pub app: String,
    /// `AppRuntimeDirs.logs_dir`; `None` se não deu para resolver (cai para o stderr).
    pub logs_dir: Option<PathBuf>,
    /// Número de `-v`: 0 = stderr desligado; 1 = info; 2 = debug; 3+ = trace.
    pub verbosity: u8,
    /// Valor de `RUST_LOG` (diretivas do `EnvFilter`); vale para o arquivo e liga o stderr.
    pub rust_log: Option<String>,
    /// Teto de arquivos de log desta app.
    pub max_files: usize,
}

impl LogOptions {
    pub fn new(app: impl Into<String>, logs_dir: Option<PathBuf>) -> Self {
        Self {
            app: app.into(),
            logs_dir,
            verbosity: 0,
            rust_log: None,
            max_files: DEFAULT_MAX_FILES,
        }
    }

    pub fn verbosity(mut self, verbosity: u8) -> Self {
        self.verbosity = verbosity;
        self
    }

    pub fn rust_log(mut self, rust_log: Option<String>) -> Self {
        self.rust_log = rust_log;
        self
    }
}

/// O que a inicialização conseguiu montar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogInit {
    /// Arquivo de log aberto; `None` = sem arquivo (só stderr).
    pub log_file: Option<PathBuf>,
    /// Se a saída legível no stderr está ligada.
    pub stderr_enabled: bool,
    /// Avisos para mostrar ao usuário (diretório de logs inacessível, `RUST_LOG` inválido…).
    pub warnings: Vec<String>,
}

/// `RUST_LOG` do ambiente, se definido e não vazio.
pub fn rust_log_from_env() -> Option<String> {
    std::env::var("RUST_LOG")
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Resolve o workspace a partir do ambiente (`KAGE_KOE_DATA_DIR`, `portable.mode` ao lado do
/// executável, `./data`, `~/Meetings`). É a mesma resolução do `kage-core`, para o `kage` gravar no
/// mesmo `logs_dir`.
pub fn workspace_paths_from_env() -> WorkspacePaths {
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

/// `AppRuntimeDirs.logs_dir` do workspace (o mesmo que o `kage-core status` mostra).
pub fn logs_dir_for(paths: &WorkspacePaths) -> Option<PathBuf> {
    OsBaseDirs::detect().map(|os| AppRuntimeDirs::from_workspace(paths, &os).logs_dir)
}

fn verbosity_level(verbosity: u8) -> LevelFilter {
    match verbosity {
        0 | 1 => LevelFilter::INFO,
        2 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    }
}

fn filter_for(rust_log: Option<&str>, default: LevelFilter) -> EnvFilter {
    rust_log
        .and_then(|directives| EnvFilter::try_new(directives).ok())
        .unwrap_or_else(|| EnvFilter::new(default.to_string()))
}

/// Monta o assinante sem instalá-lo (testável com `tracing::dispatcher::with_default`).
pub fn build(options: &LogOptions) -> (Dispatch, LogInit) {
    build_with_stderr(options, StderrSink)
}

fn build_with_stderr<K: Sink>(options: &LogOptions, stderr: K) -> (Dispatch, LogInit) {
    let mut warnings = Vec::new();

    let rust_log = match options.rust_log.as_deref().map(str::trim) {
        Some(directives) if !directives.is_empty() => {
            if EnvFilter::try_new(directives).is_ok() {
                Some(directives)
            } else {
                warnings.push(format!(
                    "RUST_LOG inválido (`{directives}`); usando o nível padrão"
                ));
                None
            }
        }
        _ => None,
    };

    let file = match &options.logs_dir {
        Some(dir) => match RollingFile::open(dir, &options.app, options.max_files) {
            Ok(file) => Some(file),
            Err(err) => {
                warnings.push(format!(
                    "não foi possível abrir o diretório de logs {}: {err}; logs só no stderr",
                    dir.display()
                ));
                None
            }
        },
        None => {
            warnings.push(
                "diretório de logs não resolvido (sem HOME/LOCALAPPDATA); logs só no stderr"
                    .to_string(),
            );
            None
        }
    };
    let log_file = file.as_ref().map(RollingFile::current_path);

    // stderr: com `-v`/`RUST_LOG`, no nível pedido; sem arquivo, cai para o stderr a partir de
    // `warn` (o aviso já explica por quê); senão, desligado.
    let stderr_default = match (options.verbosity, file.is_some()) {
        (0, true) => None,
        (0, false) => Some(LevelFilter::WARN),
        (v, _) => Some(verbosity_level(v)),
    };
    let stderr_enabled = rust_log.is_some() || stderr_default.is_some();
    let file_default = verbosity_level(options.verbosity);

    let file_layer = file.map(|sink| {
        RedactingLayer::<JsonLines, _>::new(&options.app, sink)
            .with_filter(filter_for(rust_log, file_default))
    });
    let stderr_layer = stderr_enabled.then(|| {
        RedactingLayer::<Human, _>::new(&options.app, stderr).with_filter(filter_for(
            rust_log,
            stderr_default.unwrap_or(LevelFilter::INFO),
        ))
    });
    let subscriber = Registry::default().with(file_layer).with(stderr_layer);
    (
        Dispatch::new(subscriber),
        LogInit {
            log_file,
            stderr_enabled,
            warnings,
        },
    )
}

/// Monta e instala o assinante global. Nunca falha: os avisos vão para o stderr e também ficam
/// em [`LogInit::warnings`].
pub fn init(options: &LogOptions) -> LogInit {
    let (dispatch, mut outcome) = build(options);
    if tracing::dispatcher::set_global_default(dispatch).is_err() {
        outcome
            .warnings
            .push("já havia um assinante de log global; mantido".to_string());
    }
    for warning in &outcome.warnings {
        eprintln!("{}: aviso: {warning}", options.app);
    }
    outcome
}

// ---------------------------------------------------------------------------------------------
// Eventos de comando
// ---------------------------------------------------------------------------------------------

/// Início e fim de um comando, com a duração. Registra só o nome do comando (nunca argumentos
/// livres, como termos de busca ou títulos).
#[derive(Debug)]
pub struct CommandLog {
    command: &'static str,
    started: Instant,
}

impl CommandLog {
    pub fn start(command: &'static str) -> Self {
        tracing::info!(
            command,
            version = env!("CARGO_PKG_VERSION"),
            "comando iniciado"
        );
        Self {
            command,
            started: Instant::now(),
        }
    }

    /// Registra o fim: `info` no sucesso, `error` (com a mensagem, redigida) na falha.
    pub fn finish(self, error: Option<&dyn fmt::Display>) {
        let elapsed_ms = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match error {
            None => tracing::info!(command = self.command, elapsed_ms, "comando concluído"),
            Some(err) => tracing::error!(
                command = self.command,
                elapsed_ms,
                error = %err,
                "comando falhou"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    // Chaves FALSAS, só com o formato das reais.
    const FAKE_ANTHROPIC: &str = "sk-ant-api03-FAKEfake0123456789abcdefFAKE";
    const FAKE_OPENAI: &str = "sk-proj-FAKEfake0123456789abcdefghij";
    const FAKE_GOOGLE: &str = "AIzaSyFAKE-fake_0123456789abcdefghijkl";
    const FAKE_TOKEN: &str = "Zx9fQ2LmP8vT4kWb7RnA1cYd";
    const FAKE_HF: &str = "hf_FAKEfake0123456789abcdefghijklmnop";

    #[derive(Clone, Default)]
    struct MemorySink(Arc<Mutex<Vec<String>>>);

    impl MemorySink {
        fn lines(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Sink for MemorySink {
        fn write_line(&self, line: &str) {
            self.0.lock().unwrap().push(line.to_string());
        }
    }

    fn assert_clean(text: &str, secrets: &[&str]) {
        for secret in secrets {
            assert!(!text.contains(secret), "vazou `{secret}` em: {text}");
        }
    }

    #[test]
    fn redacts_authorization_headers_in_any_shape() {
        let cases = [
            "Authorization: Bearer Zx9fQ2LmP8vT4kWb7RnA1cYd",
            "authorization=Basic Zx9fQ2LmP8vT4kWb7RnA1cYd",
            r#"{"authorization":"Bearer Zx9fQ2LmP8vT4kWb7RnA1cYd"}"#,
            r#"headers={\"Authorization\": \"Bearer Zx9fQ2LmP8vT4kWb7RnA1cYd\"}"#,
            "Proxy-Authorization: Zx9fQ2LmP8vT4kWb7RnA1cYd",
        ];
        for case in cases {
            let out = redact_text(case);
            assert_clean(&out, &[FAKE_TOKEN]);
            assert!(out.contains(REDACTED), "{out}");
        }
    }

    #[test]
    fn redacts_api_key_headers() {
        for header in ["x-api-key", "X-Goog-Api-Key", "api-key"] {
            let out = redact_text(&format!("{header}: Zx9fQ2LmP8vT4kWb7RnA1cYd")).into_owned();
            assert_eq!(out, format!("{header}: {REDACTED}"));
        }
    }

    #[test]
    fn redacts_loose_bearer_tokens() {
        let out = redact_text("retry with Bearer Zx9fQ2LmP8vT4kWb7RnA1cYd after 401");
        assert_eq!(out, format!("retry with Bearer {REDACTED} after 401"));
    }

    #[test]
    fn redacts_keys_with_known_prefixes() {
        for key in [FAKE_ANTHROPIC, FAKE_OPENAI, FAKE_GOOGLE, FAKE_HF] {
            let out =
                redact_text(&format!("falha ao chamar o provedor com {key}: 401")).into_owned();
            assert_eq!(
                out,
                format!("falha ao chamar o provedor com {REDACTED}: 401")
            );
        }
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.FAKEfakeFAKEfake";
        assert_eq!(redact_text(jwt), REDACTED);
        assert_eq!(
            redact_text("aws AKIAFAKEFAKEFAKE1234 ok"),
            format!("aws {REDACTED} ok")
        );
    }

    #[test]
    fn redacts_high_entropy_values_of_sensitive_names_in_text() {
        let out = redact_text(&format!(
            "GET /v1/models?key={FAKE_TOKEN}&alt=json token: {FAKE_TOKEN}"
        ))
        .into_owned();
        assert_clean(&out, &[FAKE_TOKEN]);
        assert!(out.contains(&format!("key={REDACTED}")), "{out}");
        assert!(out.contains(&format!("token: {REDACTED}")), "{out}");
        // Valores curtos ou de baixa entropia ficam: contagens e nomes não são segredos.
        assert_eq!(redact_text("max_tokens=1024"), "max_tokens=1024");
        assert_eq!(redact_text("key=session"), "key=session");
    }

    #[test]
    fn redacts_passwords_and_secrets_even_when_short() {
        assert_eq!(
            redact_text("password=hunter2 user=ana"),
            format!("password={REDACTED} user=ana")
        );
        assert_eq!(
            redact_text(r#"{"client_secret": "abc123"}"#),
            format!(r#"{{"client_secret": "{REDACTED}"}}"#)
        );
        assert_eq!(redact_text("password=true"), "password=true");
    }

    #[test]
    fn redacts_credentials_in_urls() {
        let out = redact_text("webdav https://ana:hunter2@dav.example.com/x falhou");
        assert_eq!(
            out,
            format!("webdav https://{REDACTED}@dav.example.com/x falhou")
        );
    }

    #[test]
    fn redact_field_uses_the_field_name() {
        assert_eq!(redact_field("api_key", FAKE_TOKEN), REDACTED);
        assert_eq!(redact_field("access_token", FAKE_TOKEN), REDACTED);
        assert_eq!(redact_field("secret", "abc"), REDACTED);
        assert_eq!(redact_field("password", "hunter2"), REDACTED);
        // O mesmo valor num campo não sensível só sai se casar outro padrão.
        assert_eq!(redact_field("session_id", FAKE_TOKEN), FAKE_TOKEN);
        assert_eq!(redact_field("prompt_tokens", "1234"), "1234");
        assert_eq!(redact_field("model", FAKE_OPENAI), REDACTED);
    }

    #[test]
    fn ordinary_text_is_untouched() {
        let text = "sessão 2026-12-16_reuniao gravada: 12 segmentos, 00:49 (risk-assessment ok)";
        assert!(matches!(redact_text(text), Cow::Borrowed(_)));
        assert!(!is_high_entropy("aaaaaaaaaaaaaaaaaaaa"));
        assert!(is_high_entropy(FAKE_TOKEN));
    }

    fn options(dir: &Path) -> LogOptions {
        LogOptions::new("kage-test", Some(dir.join("logs")))
    }

    fn read_log(init: &LogInit) -> String {
        fs::read_to_string(init.log_file.as_ref().expect("arquivo de log aberto")).unwrap()
    }

    #[test]
    fn end_to_end_secret_never_reaches_the_log_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (dispatch, init) = build(&options(tmp.path()));
        assert!(init.warnings.is_empty(), "{:?}", init.warnings);
        assert!(!init.stderr_enabled, "stderr só com -v/RUST_LOG");
        tracing::dispatcher::with_default(&dispatch, || {
            let span = tracing::info_span!("provider", api_key = FAKE_ANTHROPIC, attempt = 1);
            let _guard = span.enter();
            tracing::info!(
                api_key = FAKE_OPENAI,
                token = %FAKE_TOKEN,
                header = ?format!("x-goog-api-key: {FAKE_GOOGLE}"),
                "chamando com Authorization: Bearer {FAKE_TOKEN} e {FAKE_HF}"
            );
            tracing::warn!(password = "hunter2", "login falhou");
        });
        let content = read_log(&init);
        assert_clean(
            &content,
            &[
                FAKE_ANTHROPIC,
                FAKE_OPENAI,
                FAKE_GOOGLE,
                FAKE_TOKEN,
                FAKE_HF,
                "hunter2",
            ],
        );
        let lines: Vec<Value> = content
            .lines()
            .map(|line| serde_json::from_str(line).expect("uma linha = um JSON"))
            .collect();
        assert_eq!(lines.len(), 2, "{content}");
        let first = &lines[0];
        assert_eq!(first["level"], "INFO");
        assert_eq!(first["app"], "kage-test");
        assert_eq!(first["fields"]["api_key"], REDACTED);
        assert_eq!(first["fields"]["token"], REDACTED);
        assert_eq!(first["spans"][0]["name"], "provider");
        assert_eq!(first["spans"][0]["fields"]["api_key"], REDACTED);
        assert_eq!(first["spans"][0]["fields"]["attempt"], 1);
        assert!(first["message"]
            .as_str()
            .unwrap()
            .starts_with("chamando com Authorization: [REDACTED]"));
        assert_eq!(lines[1]["fields"]["password"], REDACTED);
    }

    #[test]
    fn default_file_level_is_info_and_verbosity_raises_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (dispatch, init) = build(&options(tmp.path()));
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::debug!("detalhe");
            tracing::info!("visível");
        });
        let content = read_log(&init);
        assert!(!content.contains("detalhe") && content.contains("visível"));

        let tmp = tempfile::tempdir().unwrap();
        let sink = MemorySink::default();
        let (dispatch, init) = build_with_stderr(&options(tmp.path()).verbosity(2), sink.clone());
        assert!(init.stderr_enabled);
        tracing::dispatcher::with_default(&dispatch, || tracing::debug!(count = 3, "detalhe"));
        assert!(read_log(&init).contains("detalhe"));
        let lines = sink.lines();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("DEBUG") && lines[0].ends_with("detalhe count=3"));
    }

    #[test]
    fn rust_log_enables_stderr_and_filters_both_outputs() {
        let tmp = tempfile::tempdir().unwrap();
        let sink = MemorySink::default();
        let opts = options(tmp.path()).rust_log(Some("warn".into()));
        let (dispatch, init) = build_with_stderr(&opts, sink.clone());
        assert!(init.stderr_enabled);
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!("baixo");
            tracing::warn!(api_key = FAKE_TOKEN, "alto");
        });
        let lines = sink.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains(&format!("alto api_key={REDACTED}")));
        let content = read_log(&init);
        assert!(!content.contains("baixo") && content.contains("alto"));

        let (_, init) = build_with_stderr(
            &options(tmp.path()).rust_log(Some("nível=??".into())),
            MemorySink::default(),
        );
        assert!(init
            .warnings
            .iter()
            .any(|w| w.contains("RUST_LOG inválido")));
    }

    #[test]
    fn unusable_logs_dir_falls_back_to_stderr_with_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let blocker = tmp.path().join("arquivo");
        fs::write(&blocker, b"nao sou diretorio").unwrap();
        let sink = MemorySink::default();
        let opts = LogOptions::new("kage-test", Some(blocker.join("logs")));
        let (dispatch, init) = build_with_stderr(&opts, sink.clone());
        assert_eq!(init.log_file, None);
        assert!(init.stderr_enabled);
        assert!(init.warnings[0].contains("logs só no stderr"), "{init:?}");
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::info!("silencioso");
            tracing::warn!(token = FAKE_TOKEN, "ainda chega ao stderr");
        });
        let lines = sink.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("ainda chega ao stderr"));
        assert_clean(&lines[0], &[FAKE_TOKEN]);

        let (_, init) = build_with_stderr(&LogOptions::new("kage-test", None), sink);
        assert!(init.stderr_enabled && init.log_file.is_none());
        assert_eq!(init.warnings.len(), 1);
    }

    #[test]
    fn log_file_name_and_date_parsing() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        let path = log_file_path(Path::new("/logs"), "kage-core", date);
        assert_eq!(path, Path::new("/logs/kage-core.2026-12-16.jsonl"));
        assert_eq!(
            log_file_date("kage-core", "kage-core.2026-12-16.jsonl"),
            Some(date)
        );
        // `kage` não confunde os arquivos do `kage-core` (e vice-versa).
        assert_eq!(log_file_date("kage", "kage-core.2026-12-16.jsonl"), None);
        assert_eq!(log_file_date("kage-core", "kage.2026-12-16.jsonl"), None);
        assert_eq!(log_file_date("kage", "kage.notes.jsonl"), None);
    }

    #[test]
    fn rotates_daily_and_keeps_at_most_max_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let start = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        // Arquivos antigos de 10 dias, um de outra app e um qualquer.
        for offset in 0..10u64 {
            let day = start - chrono::Days::new(10 - offset);
            fs::write(log_file_path(dir, "kage", day), b"{}\n").unwrap();
        }
        fs::write(log_file_path(dir, "kage-core", start), b"{}\n").unwrap();
        fs::write(dir.join("notas.txt"), b"x").unwrap();

        let today = Arc::new(Mutex::new(start));
        let clock_today = Arc::clone(&today);
        let file = RollingFile::open_with_clock(
            dir,
            "kage",
            3,
            Box::new(move || *clock_today.lock().unwrap()),
        )
        .unwrap();
        file.write_line("dia 1");
        *today.lock().unwrap() = start + chrono::Days::new(1);
        file.write_line("dia 2");
        assert_eq!(
            file.current_path(),
            log_file_path(dir, "kage", start + chrono::Days::new(1))
        );

        let mut kage_logs: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|name| log_file_date("kage", name).is_some())
            .collect();
        kage_logs.sort();
        assert_eq!(
            kage_logs,
            [
                "kage.2026-11-30.jsonl",
                "kage.2026-12-01.jsonl",
                "kage.2026-12-02.jsonl"
            ]
        );
        assert_eq!(
            fs::read_to_string(log_file_path(dir, "kage", start)).unwrap(),
            "dia 1\n"
        );
        assert_eq!(
            fs::read_to_string(log_file_path(dir, "kage", start + chrono::Days::new(1))).unwrap(),
            "dia 2\n"
        );
        assert!(log_file_path(dir, "kage-core", start).exists());
        assert!(dir.join("notas.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn log_files_are_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let (_, init) = build(&options(tmp.path()));
        let mode = fs::metadata(init.log_file.unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn command_log_records_name_and_duration_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (dispatch, init) = build(&options(tmp.path()));
        tracing::dispatcher::with_default(&dispatch, || {
            CommandLog::start("search").finish(None);
            CommandLog::start("transcribe")
                .finish(Some(&format!("provedor recusou a chave {FAKE_OPENAI}")));
        });
        let content = read_log(&init);
        assert_clean(&content, &[FAKE_OPENAI]);
        let lines: Vec<Value> = content
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0]["fields"]["command"], "search");
        assert!(lines[1]["fields"]["elapsed_ms"].is_u64());
        assert_eq!(lines[3]["level"], "ERROR");
        assert_eq!(
            lines[3]["fields"]["error"],
            format!("provedor recusou a chave {REDACTED}")
        );
    }
}
