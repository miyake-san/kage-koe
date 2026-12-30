//! Configuração do Core lida do `config.toml` (`AppRuntimeDirs::config_file`; RFC 07 §1).
//!
//! - **Nunca impede gravar.** [`load`] sempre devolve valores prontos para uso. Arquivo ausente usa
//!   os padrões em silêncio; arquivo ou campo inválido usa o próximo valor da precedência, com um
//!   aviso em [`CoreConfig::warnings`]. Nada é impresso aqui: quem chama mostra os avisos.
//! - **Precedência, campo a campo:** linha de comando ([`Overrides`]), variável de ambiente,
//!   `config.toml`, padrão. Hoje só os caminhos do VAD têm variável ([`SILERO_MODEL_ENV`] e
//!   [`ORT_DYLIB_ENV`]), e só os campos de `[recording]` têm opção na linha de comando.
//! - **Sem vazamento:** os avisos citam o campo ou a posição, nunca o valor nem trechos do arquivo.
//!   Ele é editado à mão e pode ter um segredo no lugar errado.
//! - **Dentro do `KageKoe.app`** ([`crate::bundle`]), a ONNX Runtime é só a do app: a variável, o
//!   arquivo e o workspace são ignorados, com aviso. O modelo do app vem antes do do workspace.
//! - Seções e chaves desconhecidas são aceitas: os outros módulos usam o mesmo arquivo.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use kage_core_audio::MicDeviceSelection;
use kage_core_storage::{AppRuntimeDirs, OsBaseDirs, WorkspacePaths};
use serde::Serialize;
use toml::{Table, Value};

use crate::bundle::Location;
use crate::recording::ChannelLanguages;

/// Idioma usado quando nada o define.
pub const DEFAULT_LANGUAGE: &str = "pt-BR";
/// Variável de ambiente com o caminho do `silero_vad.onnx`.
pub const SILERO_MODEL_ENV: &str = "KAGE_SILERO_MODEL";
/// Variável de ambiente com o caminho da `libonnxruntime`.
pub const ORT_DYLIB_ENV: &str = "ORT_DYLIB_PATH";
/// Teto do `config.toml`; acima dele, o arquivo é ignorado com aviso.
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Onde o Silero pode estar, a partir de `models_dir`: `scripts/fetch-vad-assets.sh` e
/// `kage-core models download silero-vad-v5`.
const SILERO_MODEL_PLACES: [&str; 2] = [
    "silero-vad/silero_vad.onnx",
    "silero-vad-v5/silero_vad.onnx",
];
/// Onde o `scripts/fetch-vad-assets.sh` deixa a ONNX Runtime, a partir de `_system`.
const ORT_DYLIB_PLACE: &str = "runtimes/onnxruntime/libonnxruntime.dylib";

/// Este processo já avisou que ignora outra ONNX Runtime? O app relê a configuração a cada gravação.
static IGNORED_RUNTIME_TOLD: AtomicBool = AtomicBool::new(false);

/// De onde veio um valor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Cli,
    Env,
    File,
    /// Arquivo encontrado num dos lugares conhecidos do workspace.
    Workspace,
    /// Arquivo que veio no `KageKoe.app`.
    Bundle,
    Default,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cli => "linha de comando",
            Self::Env => "variável de ambiente",
            Self::File => "config.toml",
            Self::Workspace => "encontrado no workspace",
            Self::Bundle => "do KageKoe.app",
            Self::Default => "padrão",
        }
    }
}

/// Um valor em uso e a origem dele.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Setting<T> {
    pub value: T,
    pub source: Source,
}

impl<T> Setting<T> {
    fn new(value: T, source: Source) -> Self {
        Self { value, source }
    }
}

/// O que a linha de comando (ou o app) impõe sobre o resto. `None` = não informado.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    pub language: Option<String>,
    pub language_remote: Option<String>,
    pub mic_device: Option<MicDeviceSelection>,
    pub bleed_gate: Option<bool>,
}

/// O que aconteceu com o `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    /// Lido (campos inválidos, se houver, estão nos avisos).
    Read,
    /// Não existe: os padrões valem.
    Missing,
    /// Existe, mas foi ignorado por inteiro (ilegível, grande demais ou TOML inválido).
    Ignored,
}

/// Os dois arquivos que o Silero precisa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VadPaths {
    pub silero_model: PathBuf,
    pub onnxruntime_dylib: PathBuf,
}

/// Configuração pronta para uso.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreConfig {
    /// Caminho do `config.toml`; `None` se os diretórios do SO não foram resolvidos (sem `HOME`).
    pub file: Option<PathBuf>,
    pub file_state: FileState,
    /// Idioma do mic ("Você").
    pub language: Setting<String>,
    /// Idioma do áudio do sistema ("Remoto"). Sem valor próprio, é o do mic.
    pub language_remote: Setting<String>,
    pub mic_device: Setting<MicDeviceSelection>,
    pub bleed_gate: Setting<bool>,
    pub silero_model: Option<Setting<PathBuf>>,
    pub onnxruntime_dylib: Option<Setting<PathBuf>>,
    /// Avisos para mostrar ao usuário, sem nenhum valor do arquivo.
    pub warnings: Vec<String>,
}

impl CoreConfig {
    pub fn languages(&self) -> ChannelLanguages {
        ChannelLanguages::new(
            self.language.value.clone(),
            Some(self.language_remote.value.clone()),
        )
    }

    /// Caminhos do Silero; `None` (falta o modelo ou a biblioteca) = VAD de energia.
    pub fn vad_paths(&self) -> Option<VadPaths> {
        Some(VadPaths {
            silero_model: self.silero_model.as_ref()?.value.clone(),
            onnxruntime_dylib: self.onnxruntime_dylib.as_ref()?.value.clone(),
        })
    }

    /// Linhas do `kage-core status`: arquivo, valores em uso e avisos.
    pub fn status_lines(&self) -> Vec<String> {
        let file = match &self.file {
            Some(path) => path.display().to_string(),
            None => "(caminho não resolvido)".to_string(),
        };
        let state = match self.file_state {
            FileState::Read => "lido",
            FileState::Missing => "não existe; usando os padrões",
            FileState::Ignored => "ignorado; usando os padrões",
        };
        let gate = if self.bleed_gate.value {
            "ligado"
        } else {
            "desligado"
        };
        let mut lines = vec![
            format!("Config:    {file} ({state})"),
            line("idioma (Você)", &self.language.value, self.language.source),
            line(
                "idioma (Remoto)",
                &self.language_remote.value,
                self.language_remote.source,
            ),
            line(
                "microfone",
                mic_text(&self.mic_device.value),
                self.mic_device.source,
            ),
            line("bleed gate", gate, self.bleed_gate.source),
            format!("  VAD: {}", self.vad_engine().1),
            asset_line("modelo Silero", self.silero_model.as_ref()),
            asset_line("ONNX Runtime", self.onnxruntime_dylib.as_ref()),
        ];
        lines.extend(self.warnings.iter().map(|w| format!("  ⚠ {w}")));
        lines
    }

    /// Os mesmos dados de [`Self::status_lines`] para o `--json`.
    pub fn status_json(&self) -> serde_json::Value {
        serde_json::json!({
            "file": self.file,
            "file_state": self.file_state,
            "recording": {
                "language": self.language,
                "language_remote": self.language_remote,
                "mic_device": Setting::new(
                    mic_text(&self.mic_device.value),
                    self.mic_device.source,
                ),
                "bleed_gate": self.bleed_gate,
            },
            "vad": {
                "engine": self.vad_engine().0,
                "silero_model": self.silero_model,
                "onnxruntime_dylib": self.onnxruntime_dylib,
            },
            "warnings": self.warnings,
        })
    }

    /// VAD que este build usaria: id e texto. O Silero só existe com `macos-live`.
    fn vad_engine(&self) -> (&'static str, &'static str) {
        let supported = cfg!(all(target_os = "macos", feature = "macos-live"));
        match (self.vad_paths().is_some(), supported) {
            (true, true) => ("silero", "Silero v5"),
            (true, false) => ("energy", "energia (este build não inclui o Silero)"),
            (false, _) => (
                "energy",
                "energia (falta o modelo Silero ou a ONNX Runtime)",
            ),
        }
    }
}

fn line(name: &str, value: &str, source: Source) -> String {
    format!("  {name}: {value} ({})", source.label())
}

fn asset_line(name: &str, asset: Option<&Setting<PathBuf>>) -> String {
    match asset {
        Some(s) => line(name, &s.value.display().to_string(), s.source),
        None => format!("  {name}: não encontrado"),
    }
}

fn mic_text(mic: &MicDeviceSelection) -> &str {
    match mic {
        MicDeviceSelection::Auto => "auto",
        MicDeviceSelection::SystemDefault => "default",
        MicDeviceSelection::Uid(uid) => uid,
    }
}

/// Idioma BCP-47 de forma simples (`pt-BR`, `zh-Hans-CN`, `en_US`): letras, dígitos, `-` e `_`.
/// `None` se não for; a mensagem fica com quem chama, porque o valor pode não ser exibível.
pub fn parse_locale(s: &str) -> Option<String> {
    let s = s.trim();
    let valid = s.len() <= 35
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    valid.then(|| s.to_string())
}

/// Carrega a configuração do workspace com o ambiente do processo. O app usa
/// `load(&paths, &Overrides::default())`.
pub fn load(paths: &WorkspacePaths, overrides: &Overrides) -> CoreConfig {
    let file =
        OsBaseDirs::detect().map(|os| AppRuntimeDirs::from_workspace(paths, &os).config_file());
    let env = |name: &str| std::env::var_os(name);
    load_at(
        &Location::current(),
        &IGNORED_RUNTIME_TOLD,
        paths,
        file,
        &env,
        overrides,
    )
}

/// [`load`] fora do bundle, com o caminho do arquivo e o ambiente injetados (testável sem mexer no
/// processo).
pub fn load_with(
    paths: &WorkspacePaths,
    file: Option<PathBuf>,
    env: &dyn Fn(&str) -> Option<OsString>,
    overrides: &Overrides,
) -> CoreConfig {
    let told = AtomicBool::new(false);
    load_at(&Location::Outside, &told, paths, file, env, overrides)
}

fn load_at(
    location: &Location,
    ignored_told: &AtomicBool,
    paths: &WorkspacePaths,
    file: Option<PathBuf>,
    env: &dyn Fn(&str) -> Option<OsString>,
    overrides: &Overrides,
) -> CoreConfig {
    let env = |name: &str| env(name).filter(|v| !v.is_empty());
    let mut warnings = Vec::new();

    let (file_state, table) = match file.as_deref().map(read_table) {
        None | Some(Ok(None)) => (FileState::Missing, Table::new()),
        Some(Ok(Some(table))) => (FileState::Read, table),
        Some(Err(reason)) => {
            warnings.push(format!("config.toml ignorado: {reason}"));
            (FileState::Ignored, Table::new())
        }
    };
    let home = env("HOME")
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from);
    let values = FileValues::extract(&table, home.as_deref(), &mut warnings);

    let language = pick(
        overrides.language.clone(),
        values.language,
        DEFAULT_LANGUAGE.to_string(),
    );
    let language_remote = pick(
        overrides.language_remote.clone(),
        values.language_remote,
        language.value.clone(),
    );
    let mic_device = pick(
        overrides.mic_device.clone(),
        values.mic_device,
        MicDeviceSelection::default(),
    );
    let bleed_gate = pick(overrides.bleed_gate, values.bleed_gate, true);

    let from_bundle = location
        .silero_model()
        .map(|path| Setting::new(path, Source::Bundle));
    let from_workspace = SILERO_MODEL_PLACES
        .map(|place| Setting::new(paths.models_dir.join(place), Source::Workspace));
    let model_places: Vec<_> = from_bundle.into_iter().chain(from_workspace).collect();
    let silero_model = find_asset(
        env(SILERO_MODEL_ENV),
        values.silero_model,
        "[vad].silero_model",
        &model_places,
        &mut warnings,
    );
    let ort_in_workspace = paths.system_dir.join(ORT_DYLIB_PLACE);
    let onnxruntime_dylib = if *location == Location::Outside {
        find_asset(
            env(ORT_DYLIB_ENV),
            values.onnxruntime_dylib,
            "[vad].onnxruntime_dylib",
            &[Setting::new(ort_in_workspace, Source::Workspace)],
            &mut warnings,
        )
    } else {
        let ignored = [
            (env(ORT_DYLIB_ENV).is_some(), ORT_DYLIB_ENV),
            (
                values.onnxruntime_dylib.is_some(),
                "[vad].onnxruntime_dylib do config.toml",
            ),
            (ort_in_workspace.exists(), "a de _system/runtimes"),
        ];
        bundled_onnxruntime(location, &ignored, ignored_told, &mut warnings)
    };
    // Quem configurou só metade no arquivo espera o Silero: diz o que falta.
    let from_file = |s: &Option<Setting<PathBuf>>| {
        s.as_ref()
            .is_some_and(|setting| setting.source == Source::File)
    };
    if from_file(&silero_model) && onnxruntime_dylib.is_none() {
        warnings.push(
            "config.toml: há [vad].silero_model, mas a ONNX Runtime não foi encontrada; usando o \
             VAD de energia"
                .to_string(),
        );
    }
    if from_file(&onnxruntime_dylib) && silero_model.is_none() {
        warnings.push(
            "config.toml: há [vad].onnxruntime_dylib, mas o modelo Silero não foi encontrado; \
             usando o VAD de energia"
                .to_string(),
        );
    }

    CoreConfig {
        file,
        file_state,
        language,
        language_remote,
        mic_device,
        bleed_gate,
        silero_model,
        onnxruntime_dylib,
        warnings,
    }
}

fn pick<T>(cli: Option<T>, file: Option<T>, default: T) -> Setting<T> {
    match (cli, file) {
        (Some(value), _) => Setting::new(value, Source::Cli),
        (None, Some(value)) => Setting::new(value, Source::File),
        (None, None) => Setting::new(default, Source::Default),
    }
}

/// A ONNX Runtime do bundle, e nenhuma outra. `ignored`: o que mais foi definido, e o nome; o aviso
/// sai uma vez, marcado em `told`.
fn bundled_onnxruntime(
    location: &Location,
    ignored: &[(bool, &str)],
    told: &AtomicBool,
    warnings: &mut Vec<String>,
) -> Option<Setting<PathBuf>> {
    let ignored: Vec<&str> = ignored
        .iter()
        .filter_map(|(defined, name)| defined.then_some(*name))
        .collect();
    if !ignored.is_empty() && !told.swap(true, Ordering::Relaxed) {
        warnings.push(format!(
            "no KageKoe.app só vale a ONNX Runtime do próprio app; ignorado: {}",
            ignored.join(", ")
        ));
    }
    let own = location.onnxruntime();
    if own.is_none() {
        warnings.push(
            "a ONNX Runtime do KageKoe.app não foi encontrada; usando o VAD de energia (instale o \
             app de novo)"
                .to_string(),
        );
    }
    own.map(|path| Setting::new(path, Source::Bundle))
}

/// Variável de ambiente (sem conferir: se o arquivo não abrir, o `make_vad` avisa, como sempre),
/// `config.toml` e, por fim, os lugares conhecidos, na ordem.
fn find_asset(
    env: Option<OsString>,
    file: Option<PathBuf>,
    key: &str,
    places: &[Setting<PathBuf>],
    warnings: &mut Vec<String>,
) -> Option<Setting<PathBuf>> {
    if let Some(path) = env {
        return Some(Setting::new(PathBuf::from(path), Source::Env));
    }
    if let Some(path) = file {
        if path.is_file() {
            return Some(Setting::new(path, Source::File));
        }
        warnings.push(format!(
            "config.toml: o arquivo de {key} não foi encontrado; procurando nos lugares conhecidos"
        ));
    }
    places.iter().find(|place| place.value.is_file()).cloned()
}

/// Lê e interpreta o arquivo. `Ok(None)` = não existe; `Err` = motivo, sem conteúdo do arquivo.
fn read_table(path: &Path) -> Result<Option<Table>, String> {
    let too_big = || format!("passa de {} KiB", MAX_CONFIG_BYTES / 1024);
    let unreadable = |e: std::io::Error| format!("não foi possível ler ({})", e.kind());

    // Antes de abrir: um FIFO bloquearia a leitura.
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unreadable(e)),
    };
    if !metadata.is_file() {
        return Err("não é um arquivo comum".to_string());
    }
    if metadata.len() > MAX_CONFIG_BYTES {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes))
        .map_err(unreadable)?;
    // O arquivo pode ter crescido depois do `metadata`.
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(too_big());
    }
    let text = String::from_utf8(bytes).map_err(|_| "não é texto UTF-8".to_string())?;
    // A mensagem do `toml` traz a linha com erro: só a posição pode sair daqui.
    text.parse::<Table>().map(Some).map_err(|e| {
        let line = e
            .span()
            .and_then(|span| text.get(..span.start))
            .map(|before| before.matches('\n').count() + 1);
        match line {
            Some(line) => format!("TOML inválido perto da linha {line}"),
            None => "TOML inválido".to_string(),
        }
    })
}

/// Campos conhecidos, já validados; `None` = ausente, vazio ou inválido.
#[derive(Default)]
struct FileValues {
    language: Option<String>,
    language_remote: Option<String>,
    mic_device: Option<MicDeviceSelection>,
    bleed_gate: Option<bool>,
    silero_model: Option<PathBuf>,
    onnxruntime_dylib: Option<PathBuf>,
}

impl FileValues {
    fn extract(table: &Table, home: Option<&Path>, warnings: &mut Vec<String>) -> Self {
        let mut reader = FieldReader {
            table,
            home,
            warnings,
        };
        let language = reader.locale("recording", "language");
        let calendar_hint = reader.locale("calendars", "default_language_hint");
        Self {
            // ADR-0008: o idioma global dos calendários é o fallback.
            language: language.or(calendar_hint),
            language_remote: reader.locale("recording", "language_remote"),
            mic_device: reader.mic("recording", "mic_device"),
            bleed_gate: reader.boolean("recording", "bleed_gate"),
            silero_model: reader.path("vad", "silero_model"),
            onnxruntime_dylib: reader.path("vad", "onnxruntime_dylib"),
        }
    }
}

struct FieldReader<'a> {
    table: &'a Table,
    home: Option<&'a Path>,
    warnings: &'a mut Vec<String>,
}

impl<'a> FieldReader<'a> {
    fn warn(&mut self, section: &str, key: &str, problem: &str) {
        self.warnings.push(format!(
            "config.toml: [{section}].{key} {problem}; valor ignorado"
        ));
    }

    fn value(&mut self, section: &str, key: &str) -> Option<&'a Value> {
        match self.table.get(section)? {
            Value::Table(fields) => fields.get(key),
            _ => {
                let warning = format!("config.toml: [{section}] deveria ser uma seção; ignorada");
                // Uma vez por seção, não por campo.
                if !self.warnings.contains(&warning) {
                    self.warnings.push(warning);
                }
                None
            }
        }
    }

    /// Texto sem espaços nas pontas; vazio conta como não definido.
    fn text(&mut self, section: &str, key: &str) -> Option<&'a str> {
        match self.value(section, key)? {
            Value::String(text) => Some(text.trim()).filter(|t| !t.is_empty()),
            _ => {
                self.warn(section, key, "deveria ser um texto entre aspas");
                None
            }
        }
    }

    fn boolean(&mut self, section: &str, key: &str) -> Option<bool> {
        match self.value(section, key)? {
            Value::Boolean(value) => Some(*value),
            _ => {
                self.warn(section, key, "deveria ser true ou false");
                None
            }
        }
    }

    fn locale(&mut self, section: &str, key: &str) -> Option<String> {
        let locale = parse_locale(self.text(section, key)?);
        if locale.is_none() {
            self.warn(section, key, "não é um idioma BCP-47 (ex.: pt-BR, en-US)");
        }
        locale
    }

    fn mic(&mut self, section: &str, key: &str) -> Option<MicDeviceSelection> {
        let text = self.text(section, key)?;
        if text.chars().any(char::is_control) {
            self.warn(section, key, "tem caracteres de controle");
            return None;
        }
        // Todo texto é aceito: o que não é `default` nem `auto` é um UID.
        text.parse().ok()
    }

    fn path(&mut self, section: &str, key: &str) -> Option<PathBuf> {
        let text = self.text(section, key)?;
        let path = match text.strip_prefix("~/") {
            Some(rest) => match self.home {
                Some(home) => home.join(rest),
                None => {
                    self.warn(
                        section,
                        key,
                        "usa `~/`, mas a pasta do usuário não foi resolvida",
                    );
                    return None;
                }
            },
            None => PathBuf::from(text),
        };
        if path.is_absolute() {
            return Some(path);
        }
        self.warn(
            section,
            key,
            "deveria ser um caminho absoluto ou começar com `~/`",
        );
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::tests::fake_bundle;
    use kage_core_storage::RuntimeMode;

    const SECRET: &str = "sk-ant-FAKE-nao-pode-vazar-0123456789";

    /// Workspace, `config.toml` e `HOME` num diretório temporário.
    struct Fixture {
        root: tempfile::TempDir,
        paths: WorkspacePaths,
        told: AtomicBool,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let paths =
                WorkspacePaths::from_root(RuntimeMode::Portable, root.path().join("workspace"));
            Self {
                root,
                paths,
                told: AtomicBool::new(false),
            }
        }

        fn with(content: impl AsRef<[u8]>) -> Self {
            let fixture = Self::new();
            std::fs::write(fixture.file(), content).unwrap();
            fixture
        }

        fn file(&self) -> PathBuf {
            self.root.path().join("config.toml")
        }

        fn load(&self) -> CoreConfig {
            self.load_with(&[], &Overrides::default())
        }

        fn load_with(&self, vars: &[(&str, &Path)], overrides: &Overrides) -> CoreConfig {
            self.load_at(&Location::Outside, vars, overrides)
        }

        fn load_at(
            &self,
            location: &Location,
            vars: &[(&str, &Path)],
            overrides: &Overrides,
        ) -> CoreConfig {
            let env = |name: &str| {
                if name == "HOME" {
                    return Some(self.root.path().as_os_str().to_owned());
                }
                vars.iter()
                    .find(|(var, _)| *var == name)
                    .map(|(_, value)| value.as_os_str().to_owned())
            };
            super::load_at(
                location,
                &self.told,
                &self.paths,
                Some(self.file()),
                &env,
                overrides,
            )
        }
    }

    fn touch(path: &Path) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
        path.to_path_buf()
    }

    fn assert_defaults(config: &CoreConfig) {
        assert_eq!(
            config.language,
            Setting::new("pt-BR".into(), Source::Default)
        );
        assert_eq!(
            config.language_remote,
            Setting::new("pt-BR".into(), Source::Default)
        );
        assert_eq!(
            config.mic_device,
            Setting::new(MicDeviceSelection::SystemDefault, Source::Default)
        );
        assert_eq!(config.bleed_gate, Setting::new(true, Source::Default));
        assert_eq!(config.vad_paths(), None);
    }

    #[test]
    fn missing_file_uses_defaults_without_warnings() {
        let config = Fixture::new().load();
        assert_eq!(config.file_state, FileState::Missing);
        assert_defaults(&config);
        assert!(config.warnings.is_empty(), "{:?}", config.warnings);

        // Sem `HOME`, nem o caminho do arquivo é conhecido.
        let fixture = Fixture::new();
        let config = load_with(&fixture.paths, None, &|_| None, &Overrides::default());
        assert_eq!(
            (config.file.as_ref(), config.file_state),
            (None, FileState::Missing)
        );
        assert_defaults(&config);
        assert!(config.warnings.is_empty());
    }

    #[test]
    fn unusable_files_use_defaults_with_one_warning() {
        let mut huge = b"[recording]\nlanguage = \"en-US\"\n#".to_vec();
        huge.resize(MAX_CONFIG_BYTES as usize + 1, b'x');
        for (name, content) in [
            ("TOML inválido", b"[recording]\nlanguage = ".to_vec()),
            (
                "não UTF-8",
                b"[recording]\nlanguage = \"\xff\xfe\"".to_vec(),
            ),
            ("grande demais", huge),
        ] {
            let config = Fixture::with(content).load();
            assert_eq!(config.file_state, FileState::Ignored, "{name}");
            assert_defaults(&config);
            assert_eq!(config.warnings.len(), 1, "{name}: {:?}", config.warnings);
        }

        // Um diretório no lugar do arquivo.
        let fixture = Fixture::new();
        std::fs::create_dir(fixture.file()).unwrap();
        let config = fixture.load();
        assert_eq!(config.file_state, FileState::Ignored);
        assert_defaults(&config);
        assert_eq!(config.warnings.len(), 1);
    }

    #[test]
    fn a_file_of_exactly_the_limit_is_read() {
        let mut content = b"[recording]\nlanguage = \"en-US\"\n#".to_vec();
        content.resize(MAX_CONFIG_BYTES as usize, b'x');
        let config = Fixture::with(content).load();
        assert_eq!(config.file_state, FileState::Read, "{:?}", config.warnings);
        assert_eq!(config.language.value, "en-US");
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_file_uses_defaults_with_a_warning() {
        use std::os::unix::fs::PermissionsExt as _;
        let fixture = Fixture::with("[recording]\nlanguage = \"en-US\"\n");
        let no_access = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(fixture.file(), no_access).unwrap();
        if std::fs::read(fixture.file()).is_ok() {
            return; // root lê qualquer arquivo
        }
        let config = fixture.load();
        assert_eq!(config.file_state, FileState::Ignored);
        assert_defaults(&config);
        assert_eq!(config.warnings.len(), 1);
    }

    #[test]
    fn an_invalid_field_does_not_discard_the_others() {
        let config = Fixture::with(
            r#"
            [recording]
            language = 42
            language_remote = "en-US"
            mic_device = ["x"]
            bleed_gate = "não"
            [vad]
            silero_model = true
            "#,
        )
        .load();
        assert_eq!(config.file_state, FileState::Read);
        assert_eq!(
            config.language,
            Setting::new("pt-BR".into(), Source::Default)
        );
        assert_eq!(
            config.language_remote,
            Setting::new("en-US".into(), Source::File)
        );
        assert_eq!(config.mic_device.source, Source::Default);
        assert_eq!(config.bleed_gate, Setting::new(true, Source::Default));
        assert_eq!(config.warnings.len(), 4, "{:?}", config.warnings);
        for key in ["language", "mic_device", "bleed_gate", "silero_model"] {
            assert!(
                config
                    .warnings
                    .iter()
                    .any(|w| w.contains(&format!("].{key} "))),
                "{key}: {:?}",
                config.warnings
            );
        }

        // A seção inteira com o tipo errado gera um aviso só, e as outras valem.
        let config =
            Fixture::with("recording = 1\n[calendars]\ndefault_language_hint = \"en-US\"\n").load();
        assert_eq!(config.language.value, "en-US");
        assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
    }

    #[test]
    fn unknown_sections_and_keys_are_accepted() {
        let config = Fixture::with(
            "topo = 1\n[recording]\nlanguage = \"en-US\"\nfuturo = 3\n[outro.modulo]\nx = []\n",
        )
        .load();
        assert_eq!(config.language.value, "en-US");
        assert!(config.warnings.is_empty(), "{:?}", config.warnings);
    }

    #[test]
    fn recording_fields_follow_cli_then_file_then_default() {
        let fixture = Fixture::with(
            r#"
            [recording]
            language = "en-US"
            language_remote = "ja-JP"
            mic_device = "auto"
            bleed_gate = false
            "#,
        );
        let from_file = fixture.load();
        assert_eq!(
            from_file.language,
            Setting::new("en-US".into(), Source::File)
        );
        assert_eq!(
            from_file.language_remote,
            Setting::new("ja-JP".into(), Source::File)
        );
        assert_eq!(
            from_file.mic_device,
            Setting::new(MicDeviceSelection::Auto, Source::File)
        );
        assert_eq!(from_file.bleed_gate, Setting::new(false, Source::File));

        // Cada opção sozinha vence o arquivo e não mexe nos outros campos.
        let cli = |overrides: Overrides| fixture.load_with(&[], &overrides);
        let config = cli(Overrides {
            language: Some("fr-FR".into()),
            ..Overrides::default()
        });
        assert_eq!(config.language, Setting::new("fr-FR".into(), Source::Cli));
        assert_eq!(config.language_remote, from_file.language_remote);

        let config = cli(Overrides {
            language_remote: Some("fr-FR".into()),
            ..Overrides::default()
        });
        assert_eq!(
            config.language_remote,
            Setting::new("fr-FR".into(), Source::Cli)
        );
        assert_eq!(config.language, from_file.language);

        let config = cli(Overrides {
            mic_device: Some(MicDeviceSelection::SystemDefault),
            ..Overrides::default()
        });
        assert_eq!(
            config.mic_device,
            Setting::new(MicDeviceSelection::SystemDefault, Source::Cli)
        );

        let config = cli(Overrides {
            bleed_gate: Some(true),
            ..Overrides::default()
        });
        assert_eq!(config.bleed_gate, Setting::new(true, Source::Cli));
    }

    #[test]
    fn remote_language_defaults_to_the_mic_language_in_use() {
        let fixture = Fixture::with("[recording]\nlanguage = \"en-US\"\n");
        assert_eq!(
            fixture.load().languages(),
            ChannelLanguages::uniform("en-US")
        );
        let overrides = Overrides {
            language: Some("fr-FR".into()),
            ..Overrides::default()
        };
        assert_eq!(
            fixture.load_with(&[], &overrides).languages(),
            ChannelLanguages::uniform("fr-FR")
        );
    }

    #[test]
    fn language_falls_back_to_the_calendar_hint() {
        let hint = "[calendars]\ndefault_language_hint = \"en-US\"\n";
        assert_eq!(
            Fixture::with(hint).load().language,
            Setting::new("en-US".into(), Source::File)
        );
        let both = format!("{hint}[recording]\nlanguage = \"ja-JP\"\n");
        assert_eq!(Fixture::with(both).load().language.value, "ja-JP");
        // Vazio conta como não definido; inválido avisa e também cai no dos calendários.
        let empty = format!("{hint}[recording]\nlanguage = \"\"\n");
        let config = Fixture::with(empty).load();
        assert_eq!(config.language.value, "en-US");
        assert!(config.warnings.is_empty(), "{:?}", config.warnings);
        let invalid = format!("{hint}[recording]\nlanguage = \"pt BR\"\n");
        let config = Fixture::with(invalid).load();
        assert_eq!(config.language.value, "en-US");
        assert_eq!(config.warnings.len(), 1);
    }

    #[test]
    fn mic_device_accepts_default_auto_or_uid() {
        for (text, expected) in [
            ("default", MicDeviceSelection::SystemDefault),
            ("auto", MicDeviceSelection::Auto),
            (
                "BuiltInMicrophoneDevice",
                MicDeviceSelection::Uid("BuiltInMicrophoneDevice".into()),
            ),
        ] {
            let config = Fixture::with(format!("[recording]\nmic_device = \"{text}\"\n")).load();
            assert_eq!(config.mic_device, Setting::new(expected, Source::File));
        }
        let config = Fixture::with("[recording]\nmic_device = \"a\\u0000b\"\n").load();
        assert_eq!(config.mic_device.source, Source::Default);
        assert_eq!(config.warnings.len(), 1);
    }

    #[test]
    fn vad_paths_follow_env_then_file_then_workspace() {
        // `~/` é a pasta temporária do teste.
        let fixture = Fixture::with(
            "[vad]\nsilero_model = \"~/f/modelo.onnx\"\nonnxruntime_dylib = \"~/f/ort.dylib\"\n",
        );
        let file_model = touch(&fixture.root.path().join("f/modelo.onnx"));
        let file_dylib = touch(&fixture.root.path().join("f/ort.dylib"));
        let ws_model = touch(&fixture.paths.models_dir.join(SILERO_MODEL_PLACES[0]));
        let ws_dylib = touch(&fixture.paths.system_dir.join(ORT_DYLIB_PLACE));
        let setting = |path: &Path, source| Some(Setting::new(path.to_path_buf(), source));

        let config = fixture.load();
        assert_eq!(config.silero_model, setting(&file_model, Source::File));
        assert_eq!(config.onnxruntime_dylib, setting(&file_dylib, Source::File));

        // Cada variável sozinha vence só o campo dela.
        let env_path = Path::new("/env/arquivo");
        let none = Overrides::default();
        let config = fixture.load_with(&[(SILERO_MODEL_ENV, env_path)], &none);
        assert_eq!(config.silero_model, setting(env_path, Source::Env));
        assert_eq!(config.onnxruntime_dylib, setting(&file_dylib, Source::File));
        let config = fixture.load_with(&[(ORT_DYLIB_ENV, env_path)], &none);
        assert_eq!(config.silero_model, setting(&file_model, Source::File));
        assert_eq!(config.onnxruntime_dylib, setting(env_path, Source::Env));
        // Variável vazia conta como não definida.
        let config = fixture.load_with(&[(ORT_DYLIB_ENV, Path::new(""))], &none);
        assert_eq!(config.onnxruntime_dylib, setting(&file_dylib, Source::File));

        // Configurado, mas ausente do disco: avisa e procura no workspace.
        std::fs::remove_file(&file_model).unwrap();
        std::fs::remove_file(&file_dylib).unwrap();
        let config = fixture.load();
        assert_eq!(config.silero_model, setting(&ws_model, Source::Workspace));
        assert_eq!(
            config.onnxruntime_dylib,
            setting(&ws_dylib, Source::Workspace)
        );
        assert_eq!(config.warnings.len(), 2, "{:?}", config.warnings);
    }

    /// Sem `config.toml` e com as variáveis de hoje, o `make_vad` recebe os mesmos caminhos.
    #[test]
    fn env_variables_alone_still_enable_silero() {
        let config = Fixture::new().load_with(
            &[
                (SILERO_MODEL_ENV, Path::new("relativo/m.onnx")),
                (ORT_DYLIB_ENV, Path::new("/x/ort.dylib")),
            ],
            &Overrides::default(),
        );
        assert_eq!(
            config.vad_paths(),
            Some(VadPaths {
                silero_model: "relativo/m.onnx".into(),
                onnxruntime_dylib: "/x/ort.dylib".into(),
            })
        );
        assert!(config.warnings.is_empty());
    }

    #[test]
    fn silero_is_found_where_the_script_and_the_download_leave_it() {
        // O segundo lugar é o do `models download`, pelo catálogo.
        let entry = kage_core_stt::models::catalog_entry("silero-vad-v5").unwrap();
        assert_eq!(
            SILERO_MODEL_PLACES[1],
            format!("{}/{}", entry.id, entry.artifacts[0].filename)
        );
        for place in SILERO_MODEL_PLACES {
            let fixture = Fixture::new();
            let model = touch(&fixture.paths.models_dir.join(place));
            assert_eq!(fixture.load().vad_paths(), None, "falta a biblioteca");
            let dylib = touch(&fixture.paths.system_dir.join(ORT_DYLIB_PLACE));
            let config = fixture.load();
            assert_eq!(
                config.vad_paths(),
                Some(VadPaths {
                    silero_model: model.clone(),
                    onnxruntime_dylib: dylib,
                })
            );
            assert!(config.warnings.is_empty());
            std::fs::remove_file(model).unwrap();
            assert_eq!(fixture.load().vad_paths(), None, "falta o modelo");
        }
        // Os lugares são os do script.
        let script = include_str!("../../../../scripts/fetch-vad-assets.sh");
        for text in [
            "MODEL_DIR=\"$WORKSPACE/_system/models/silero-vad\"",
            "MODEL=\"$MODEL_DIR/silero_vad.onnx\"",
            "RUNTIME_DIR=\"$WORKSPACE/_system/runtimes/onnxruntime\"",
            "DYLIB=\"$RUNTIME_DIR/libonnxruntime.dylib\"",
        ] {
            assert!(script.contains(text), "{text}");
        }
    }

    #[test]
    fn the_bundle_needs_no_configuration() {
        let fixture = Fixture::new();
        let contents = fake_bundle(fixture.root.path());
        let location = Location::Inside(Some(contents.clone()));
        let config = fixture.load_at(&location, &[], &Overrides::default());
        assert_eq!(
            config.vad_paths(),
            Some(VadPaths {
                silero_model: contents.join("Resources/silero_vad.onnx"),
                onnxruntime_dylib: contents.join("Frameworks/libonnxruntime.dylib"),
            })
        );
        assert_eq!(config.onnxruntime_dylib.unwrap().source, Source::Bundle);
        assert!(config.warnings.is_empty(), "{:?}", config.warnings);
    }

    #[test]
    fn nothing_replaces_the_library_of_the_bundle() {
        let fixture = Fixture::with("[vad]\nonnxruntime_dylib = \"~/f/ort.dylib\"\n");
        touch(&fixture.root.path().join("f/ort.dylib"));
        touch(&fixture.paths.system_dir.join(ORT_DYLIB_PLACE));
        let planted = touch(&fixture.root.path().join("env.dylib"));
        let vars = [(ORT_DYLIB_ENV, planted.as_path())];
        let none = Overrides::default();

        let contents = fake_bundle(fixture.root.path());
        let own = contents.join("Frameworks/libonnxruntime.dylib");
        let location = Location::Inside(Some(contents));
        let config = fixture.load_at(&location, &vars, &none);
        assert_eq!(
            config.onnxruntime_dylib,
            Some(Setting::new(own.clone(), Source::Bundle))
        );
        assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
        for name in [ORT_DYLIB_ENV, "config.toml", "_system"] {
            assert!(config.warnings[0].contains(name), "{:?}", config.warnings);
        }

        // O aviso sai uma vez por processo; a regra continua valendo.
        let again = fixture.load_at(&location, &vars, &none);
        assert!(again.warnings.is_empty(), "{:?}", again.warnings);
        assert_eq!(again.onnxruntime_dylib, config.onnxruntime_dylib);

        // Sem a do bundle, ou sem saber onde está, nenhuma: VAD de energia.
        std::fs::remove_file(own).unwrap();
        for location in [location, Location::Inside(None)] {
            let config = fixture.load_at(&location, &vars, &none);
            assert_eq!(config.vad_paths(), None);
            assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
            assert!(config.warnings[0].contains("não foi encontrada"));
        }
    }

    /// O modelo não é código: a escolha do usuário continua valendo no bundle.
    #[test]
    fn a_configured_model_wins_over_the_one_in_the_bundle() {
        let fixture = Fixture::with("[vad]\nsilero_model = \"~/f/modelo.onnx\"\n");
        let configured = touch(&fixture.root.path().join("f/modelo.onnx"));
        touch(&fixture.paths.models_dir.join(SILERO_MODEL_PLACES[0]));
        let location = Location::Inside(Some(fake_bundle(fixture.root.path())));
        let load = || fixture.load_at(&location, &[], &Overrides::default());
        assert_eq!(
            load().silero_model,
            Some(Setting::new(configured.clone(), Source::File))
        );
        std::fs::remove_file(configured).unwrap();
        assert_eq!(load().silero_model.unwrap().source, Source::Bundle);
    }

    #[test]
    fn half_configured_silero_warns_and_uses_energy() {
        let fixture = Fixture::with("[vad]\nsilero_model = \"~/m.onnx\"\n");
        touch(&fixture.root.path().join("m.onnx"));
        let config = fixture.load();
        assert_eq!(config.vad_paths(), None);
        assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
    }

    #[test]
    fn relative_paths_are_refused_with_a_warning() {
        for path in ["modelos/m.onnx", "./m.onnx", "~outro/m.onnx", "~"] {
            let config = Fixture::with(format!("[vad]\nsilero_model = \"{path}\"\n")).load();
            assert_eq!(config.silero_model, None, "{path}");
            assert_eq!(config.warnings.len(), 1, "{path}: {:?}", config.warnings);
            assert!(config.warnings[0].contains("absoluto"), "{path}");
        }
    }

    #[test]
    fn warnings_never_carry_file_content() {
        for content in [
            // TOML inválido com o segredo na linha do erro, no valor e na chave.
            format!("api_key = {SECRET}\n"),
            format!("[recording]\nlanguage = \"en-US\"\n{SECRET}\n"),
            format!("{SECRET} = 1\n{SECRET} = 2\n"),
            // Segredo num campo conhecido, com valor ou tipo errado.
            format!("[recording]\nlanguage = \"{SECRET}\"\nbleed_gate = \"{SECRET}\"\n"),
            format!("[recording]\nmic_device = [\"{SECRET}\"]\n"),
            format!("[vad]\nsilero_model = \"{SECRET}\"\n"),
            format!("[vad]\nonnxruntime_dylib = \"/{SECRET}\"\n"),
            format!("recording = \"{SECRET}\"\n"),
        ] {
            let config = Fixture::with(&content).load();
            assert!(!config.warnings.is_empty(), "{content}");
            let shown = config.status_lines().join("\n") + &config.status_json().to_string();
            assert!(!shown.contains(SECRET), "{content}\n{shown}");
        }
        // Em campo desconhecido, nem aviso.
        let config = Fixture::with(format!("[llm]\napi_key = \"{SECRET}\"\n")).load();
        assert!(config.warnings.is_empty());
        assert!(!config.status_json().to_string().contains(SECRET));
    }

    #[test]
    fn status_shows_file_state_values_and_warnings() {
        let fixture = Fixture::with("[recording]\nlanguage = \"en-US\"\nbleed_gate = 1\n");
        let config = fixture.load();
        let text = config.status_lines().join("\n");
        assert!(text.contains("config.toml (lido)"), "{text}");
        assert!(
            text.contains("idioma (Você): en-US (config.toml)"),
            "{text}"
        );
        assert!(text.contains("microfone: default (padrão)"), "{text}");
        assert!(text.contains("bleed gate: ligado (padrão)"), "{text}");
        assert!(text.contains("VAD: energia"), "{text}");
        assert!(
            text.contains("⚠ config.toml: [recording].bleed_gate"),
            "{text}"
        );

        let json = config.status_json();
        assert_eq!(json["file_state"], "read");
        assert_eq!(json["recording"]["language"]["value"], "en-US");
        assert_eq!(json["recording"]["language"]["source"], "file");
        assert_eq!(json["recording"]["mic_device"]["value"], "default");
        assert_eq!(json["recording"]["bleed_gate"]["value"], true);
        assert_eq!(json["vad"]["engine"], "energy");
        assert!(json["vad"]["silero_model"].is_null());
        assert_eq!(json["warnings"].as_array().unwrap().len(), 1);

        let missing = Fixture::new().load();
        assert!(missing.status_lines()[0].contains("não existe"));
        assert_eq!(missing.status_json()["file_state"], "missing");
        let ignored = Fixture::with("=").load();
        assert!(ignored.status_lines()[0].contains("ignorado"));
        assert_eq!(ignored.status_json()["file_state"], "ignored");
    }

    #[test]
    fn example_file_is_read_without_warnings() {
        let example = include_str!("../../../../config/kage-koe.example.toml");
        let config = Fixture::with(example).load();
        assert_eq!(config.file_state, FileState::Read);
        assert!(config.warnings.is_empty(), "{:?}", config.warnings);
        // Os campos do exemplo são lidos de verdade, não só tolerados.
        for source in [
            config.language.source,
            config.mic_device.source,
            config.bleed_gate.source,
        ] {
            assert_eq!(source, Source::File);
        }
    }
}
