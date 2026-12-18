//! Resolução determinística de caminhos: `WorkspacePaths` (dados humanos, portáveis)
//! vs `AppRuntimeDirs` (estado interno específico da máquina). RFC 06 §5 + RFC 07 §1.2.3/§3.5.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use kage_core_bus::SessionId;

/// Identificador de bundle usado nos diretórios do SO (macOS).
pub const BUNDLE_ID: &str = "dev.miyake.kagekoe";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeMode {
    Portable,
    Installed,
}

/// Dados legíveis e sincronizáveis (`recordings/`, `stories/`, `_system/index.sqlite`, modelos...).
#[derive(Debug, Clone)]
pub struct WorkspacePaths {
    pub mode: RuntimeMode,
    pub root_dir: PathBuf,
    pub system_dir: PathBuf,
    pub recordings_dir: PathBuf,
    pub stories_dir: PathBuf,
    pub templates_dir: PathBuf,
    pub models_dir: PathBuf,
    pub voiceprints_dir: PathBuf,
    pub sqlite_path: PathBuf,
}

impl WorkspacePaths {
    /// Resolve caminhos com precedência determinística (RFC 06 §5.1):
    /// 1. `env_override` (`KAGE_KOE_DATA_DIR`) definido e não-vazio → Portátil.
    /// 2. `portable.mode` ao lado do executável → Portátil em `<exe_dir>/data`.
    /// 3. `<exe_dir>/data` existente e gravável, fora de pastas de sistema → Portátil.
    /// 4. Caso contrário → Instalado em `default_user_dir` (`~/Meetings`).
    ///
    /// `exe_dir` deve ser o diretório efetivo do executável (ver [`effective_exe_dir`]).
    pub fn resolve(exe_dir: &Path, default_user_dir: &Path, env_override: Option<PathBuf>) -> Self {
        let env_override = env_override.filter(|p| !p.as_os_str().is_empty());
        let adjacent_data = exe_dir.join("data");

        let (mode, root_dir) = if let Some(override_dir) = env_override {
            (RuntimeMode::Portable, override_dir)
        } else if exe_dir.join("portable.mode").exists()
            || (!is_system_dir(exe_dir) && is_writable_dir(&adjacent_data))
        {
            (RuntimeMode::Portable, adjacent_data)
        } else {
            (RuntimeMode::Installed, default_user_dir.to_path_buf())
        };

        Self::from_root(mode, root_dir)
    }

    /// Constrói o layout canônico a partir de uma raiz já resolvida.
    pub fn from_root(mode: RuntimeMode, root_dir: PathBuf) -> Self {
        let system_dir = root_dir.join("_system");
        Self {
            mode,
            recordings_dir: root_dir.join("recordings"),
            stories_dir: root_dir.join("stories"),
            templates_dir: system_dir.join("templates"),
            models_dir: system_dir.join("models"),
            voiceprints_dir: system_dir.join("voiceprints"),
            sqlite_path: system_dir.join("index.sqlite"),
            system_dir,
            root_dir,
        }
    }

    /// Cria (idempotentemente) as pastas base do workspace.
    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [
            &self.recordings_dir,
            &self.stories_dir,
            &self.templates_dir,
            &self.models_dir,
            &self.voiceprints_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// Calcula o diretório legível para uma nova sessão de gravação.
    pub fn session_dir(&self, started_at: DateTime<Utc>, slug: &str) -> PathBuf {
        let clean_slug = sanitize_slug(slug);
        let year = started_at.format("%Y").to_string();
        let month = started_at.format("%m").to_string();
        let folder = format!("{}_{}", started_at.format("%Y-%m-%d_%H-%M"), clean_slug);
        self.recordings_dir.join(year).join(month).join(folder)
    }

    /// Igual a [`Self::session_dir`], mas resolve colisões (mesmo minuto + mesmo slug, outra sessão)
    /// acrescentando o prefixo curto do UUID: `YYYY-MM-DD_HH-MM_<slug>_<short_id>` (RFC 04 §3.1.1).
    pub fn allocate_session_dir(
        &self,
        started_at: DateTime<Utc>,
        slug: &str,
        session_id: SessionId,
    ) -> PathBuf {
        let base = self.session_dir(started_at, slug);
        if !base.exists() || dir_belongs_to_session(&base, session_id) {
            return base;
        }
        let short = &session_id.simple().to_string()[..8];
        let mut name = base.file_name().map(OsString::from).unwrap_or_default();
        name.push(format!("_{short}"));
        base.with_file_name(name)
    }

    /// Caminho relativo à raiz do workspace (armazenado em `sessions.dir_path`).
    pub fn relative_to_root(&self, path: &Path) -> PathBuf {
        path.strip_prefix(&self.root_dir)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

fn dir_belongs_to_session(dir: &Path, session_id: SessionId) -> bool {
    #[derive(serde::Deserialize)]
    struct IdOnly {
        session_id: SessionId,
    }
    std::fs::read(dir.join("metadata.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<IdOnly>(&bytes).ok())
        .is_some_and(|m| m.session_id == session_id)
}

/// Diretório efetivo do executável, onde `portable.mode` e `./data` são procurados:
/// - Linux AppImage: `current_exe()` aponta para `/tmp/.mount_*`; usa-se o diretório do arquivo
///   `.AppImage` (`$APPIMAGE`).
/// - macOS bundle: binários ficam em `X.app/Contents/{MacOS,Helpers}/`; usa-se a pasta que contém
///   o `X.app` (é ali que o pacote portátil coloca `portable.mode` e `data/`, RFC 06 §5.1).
pub fn effective_exe_dir(current_exe: Option<&Path>, appimage_env: Option<&Path>) -> PathBuf {
    let dir = appimage_env
        .filter(|p| !p.as_os_str().is_empty())
        .or(current_exe)
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    app_bundle_parent(&dir).unwrap_or(dir)
}

/// `…/X.app/Contents/MacOS` (ou `Helpers`) → `…` (a pasta que contém o bundle).
fn app_bundle_parent(dir: &Path) -> Option<PathBuf> {
    let leaf = dir.file_name()?.to_str()?;
    if !matches!(leaf, "MacOS" | "Helpers") {
        return None;
    }
    let contents = dir.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let bundle = contents.parent()?;
    let is_app = bundle
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
    is_app.then(|| bundle.parent().map(Path::to_path_buf))?
}

/// Pastas protegidas onde um `./data` adjacente nunca ativa o modo portátil.
pub fn is_system_dir(dir: &Path) -> bool {
    const PREFIXES: &[&str] = &[
        "/Applications",
        "/System",
        "/Library",
        "/usr",
        "/opt",
        "/bin",
        "/sbin",
    ];
    if PREFIXES.iter().any(|p| dir.starts_with(p)) {
        return true;
    }
    // App Translocation (Gatekeeper): o `.app` roda de uma cópia somente-leitura e aleatória;
    // nada ao lado dele é dado do usuário.
    if dir
        .components()
        .any(|c| c.as_os_str() == "AppTranslocation")
    {
        return true;
    }
    let lossy = dir
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");
    lossy.contains(":\\program files") || lossy.contains(":\\windows")
}

/// Probe real de escrita: `permissions().readonly()` ignora ACLs, volumes montados somente-leitura
/// e pastas de outro usuário.
fn is_writable_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".kage-write-probe-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Diretórios base do SO para estado interno no modo Instalado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsBaseDirs {
    pub config_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl OsBaseDirs {
    /// Detecta os diretórios convencionais do SO atual a partir das variáveis de ambiente.
    /// Retorna `None` se a variável base (`HOME` / `LOCALAPPDATA`) não existir.
    pub fn detect() -> Option<Self> {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Self::for_platform(std::env::consts::OS, &var)
    }

    /// Variante pura (testável) de [`Self::detect`].
    pub fn for_platform(os: &str, var: &dyn Fn(&str) -> Option<PathBuf>) -> Option<Self> {
        match os {
            "macos" => {
                let home = var("HOME")?;
                let support = home.join("Library/Application Support").join(BUNDLE_ID);
                Some(Self {
                    config_dir: support.clone(),
                    logs_dir: home.join("Library/Logs").join(BUNDLE_ID),
                    data_dir: support,
                    cache_dir: home.join("Library/Caches").join(BUNDLE_ID),
                })
            }
            "windows" => {
                let base = var("LOCALAPPDATA")?.join("KageKoe");
                Some(Self {
                    config_dir: base.join("config"),
                    logs_dir: base.join("logs"),
                    cache_dir: base.join("cache"),
                    data_dir: base,
                })
            }
            _ => {
                let home = var("HOME")?;
                let xdg = |k: &str, fallback: &str| {
                    var(k)
                        .unwrap_or_else(|| home.join(fallback))
                        .join("kage-koe")
                };
                Some(Self {
                    config_dir: xdg("XDG_CONFIG_HOME", ".config"),
                    logs_dir: xdg("XDG_STATE_HOME", ".local/state").join("logs"),
                    data_dir: xdg("XDG_DATA_HOME", ".local/share"),
                    cache_dir: xdg("XDG_CACHE_HOME", ".cache"),
                })
            }
        }
    }
}

/// Estado interno da aplicação (config, logs, runtimes `uv`, locks, cache, cofre portátil).
/// No modo Portátil fica 100% encapsulado em `<workspace>/_system/` (zero rastros no SO).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRuntimeDirs {
    pub mode: RuntimeMode,
    pub config_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub runtimes_dir: PathBuf,
    pub locks_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub portable_vault_path: PathBuf,
}

impl AppRuntimeDirs {
    pub fn from_workspace(paths: &WorkspacePaths, os: &OsBaseDirs) -> Self {
        match paths.mode {
            RuntimeMode::Portable => {
                let sys = &paths.system_dir;
                Self {
                    mode: RuntimeMode::Portable,
                    config_dir: sys.join("config"),
                    logs_dir: sys.join("logs"),
                    runtimes_dir: sys.join("runtimes"),
                    locks_dir: sys.join("locks"),
                    cache_dir: sys.join("cache"),
                    portable_vault_path: sys.join("secrets.vault.age"),
                }
            }
            RuntimeMode::Installed => Self {
                mode: RuntimeMode::Installed,
                config_dir: os.config_dir.clone(),
                logs_dir: os.logs_dir.clone(),
                runtimes_dir: os.data_dir.join("runtimes"),
                locks_dir: os.data_dir.join("locks"),
                cache_dir: os.cache_dir.clone(),
                portable_vault_path: os.config_dir.join("secrets.vault.age"),
            },
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
}

/// Converte um título livre em slug ASCII seguro para nome de pasta.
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
    use chrono::TimeZone;
    use uuid::Uuid;

    const APP_EXE_DIR: &str = "/Applications/KageKoe.app/Contents/MacOS";

    #[test]
    fn resolves_env_override_as_portable() {
        let paths = WorkspacePaths::resolve(
            Path::new(APP_EXE_DIR),
            Path::new("/Users/me/Meetings"),
            Some(PathBuf::from("/tmp/kage-custom")),
        );
        assert_eq!(paths.mode, RuntimeMode::Portable);
        assert_eq!(
            paths.sqlite_path,
            PathBuf::from("/tmp/kage-custom/_system/index.sqlite")
        );
    }

    #[test]
    fn empty_env_override_is_ignored() {
        let paths = WorkspacePaths::resolve(
            Path::new(APP_EXE_DIR),
            Path::new("/Users/me/Meetings"),
            Some(PathBuf::new()),
        );
        assert_eq!(paths.mode, RuntimeMode::Installed);
        assert_eq!(paths.root_dir, PathBuf::from("/Users/me/Meetings"));
    }

    #[test]
    fn portable_marker_wins_over_installed() {
        let exe = tempfile::tempdir().unwrap();
        std::fs::write(exe.path().join("portable.mode"), b"").unwrap();
        let paths = WorkspacePaths::resolve(exe.path(), Path::new("/Users/me/Meetings"), None);
        assert_eq!(paths.mode, RuntimeMode::Portable);
        assert_eq!(paths.root_dir, exe.path().join("data"));
    }

    #[test]
    fn adjacent_writable_data_dir_activates_portable_mode() {
        let exe = tempfile::tempdir().unwrap();
        std::fs::create_dir(exe.path().join("data")).unwrap();
        let paths = WorkspacePaths::resolve(exe.path(), Path::new("/Users/me/Meetings"), None);
        assert_eq!(paths.mode, RuntimeMode::Portable);
    }

    #[test]
    fn without_markers_falls_back_to_installed() {
        let exe = tempfile::tempdir().unwrap();
        let paths = WorkspacePaths::resolve(exe.path(), Path::new("/Users/me/Meetings"), None);
        assert_eq!(paths.mode, RuntimeMode::Installed);
    }

    #[test]
    fn detects_system_dirs() {
        assert!(is_system_dir(Path::new(APP_EXE_DIR)));
        assert!(is_system_dir(Path::new("/usr/local/bin")));
        assert!(is_system_dir(Path::new(r"C:\Program Files\KageKoe")));
        assert!(!is_system_dir(Path::new("/Users/me/Apps/KageKoe")));
        assert!(!is_system_dir(Path::new(r"D:\Portable\KageKoe")));
    }

    #[test]
    fn appimage_env_overrides_current_exe() {
        let dir = effective_exe_dir(
            Some(Path::new("/tmp/.mount_KageKo123/usr/bin/kage-core")),
            Some(Path::new("/home/me/Apps/KageKoe.AppImage")),
        );
        assert_eq!(dir, PathBuf::from("/home/me/Apps"));
        let dir = effective_exe_dir(Some(Path::new("/opt/kage/kage-core")), None);
        assert_eq!(dir, PathBuf::from("/opt/kage"));
    }

    #[test]
    fn macos_bundle_binaries_resolve_to_the_folder_containing_the_app() {
        for exe in [
            "/Volumes/SSD/KageKoe/KageKoe.app/Contents/MacOS/KageKoe",
            "/Volumes/SSD/KageKoe/KageKoe.app/Contents/MacOS/kage-core",
            "/Volumes/SSD/KageKoe/KageKoe.app/Contents/Helpers/kage-worker-stt",
        ] {
            assert_eq!(
                effective_exe_dir(Some(Path::new(exe)), None),
                PathBuf::from("/Volumes/SSD/KageKoe"),
                "{exe}"
            );
        }
        // Pastas parecidas, mas que não são um bundle `.app`, não são reescritas.
        assert_eq!(
            effective_exe_dir(
                Some(Path::new("/Users/me/tools/Contents/MacOS/kage-core")),
                None
            ),
            PathBuf::from("/Users/me/tools/Contents/MacOS")
        );
    }

    #[test]
    fn portable_marker_next_to_app_bundle_activates_portable_mode() {
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("KageKoe.app/Contents/MacOS/kage-core");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(root.path().join("portable.mode"), b"").unwrap();

        let exe_dir = effective_exe_dir(Some(&exe), None);
        let paths = WorkspacePaths::resolve(&exe_dir, Path::new("/Users/me/Meetings"), None);
        assert_eq!(paths.mode, RuntimeMode::Portable);
        assert_eq!(paths.root_dir, root.path().join("data"));
    }

    #[test]
    fn translocated_apps_never_enable_adjacent_data() {
        let translocated = Path::new("/private/var/folders/xy/abc/T/AppTranslocation/1234-ABCD/d");
        assert!(is_system_dir(translocated));
    }

    #[test]
    fn write_probe_detects_read_only_dirs_and_leaves_no_trace() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_writable_dir(dir.path()));
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            0,
            "probe removido"
        );
        assert!(!is_writable_dir(&dir.path().join("inexistente")));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro = dir.path().join("ro");
            std::fs::create_dir(&ro).unwrap();
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
            let writable = is_writable_dir(&ro);
            std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
            let is_root = std::env::var("USER").is_ok_and(|u| u == "root");
            assert!(is_root || !writable, "pasta 0o555 não pode passar no probe");
        }
    }

    #[test]
    fn portable_runtime_dirs_are_encapsulated_in_system_dir() {
        let paths =
            WorkspacePaths::from_root(RuntimeMode::Portable, PathBuf::from("/Volumes/SSD/kage"));
        let os = OsBaseDirs::for_platform("macos", &|k| {
            (k == "HOME").then(|| PathBuf::from("/Users/me"))
        })
        .unwrap();
        let dirs = AppRuntimeDirs::from_workspace(&paths, &os);
        for dir in [
            &dirs.config_dir,
            &dirs.logs_dir,
            &dirs.runtimes_dir,
            &dirs.locks_dir,
            &dirs.cache_dir,
        ] {
            assert!(
                dir.starts_with("/Volumes/SSD/kage/_system"),
                "{dir:?} escapou do workspace portátil"
            );
        }
        assert_eq!(
            dirs.portable_vault_path,
            PathBuf::from("/Volumes/SSD/kage/_system/secrets.vault.age")
        );
    }

    #[test]
    fn installed_runtime_dirs_follow_os_conventions() {
        let paths =
            WorkspacePaths::from_root(RuntimeMode::Installed, PathBuf::from("/Users/me/Meetings"));
        let mac = OsBaseDirs::for_platform("macos", &|k| {
            (k == "HOME").then(|| PathBuf::from("/Users/me"))
        })
        .unwrap();
        let dirs = AppRuntimeDirs::from_workspace(&paths, &mac);
        assert_eq!(
            dirs.config_file(),
            PathBuf::from("/Users/me/Library/Application Support/dev.miyake.kagekoe/config.toml")
        );
        assert_eq!(
            dirs.logs_dir,
            PathBuf::from("/Users/me/Library/Logs/dev.miyake.kagekoe")
        );

        let linux = OsBaseDirs::for_platform("linux", &|k| {
            (k == "HOME").then(|| PathBuf::from("/home/me"))
        })
        .unwrap();
        assert_eq!(linux.config_dir, PathBuf::from("/home/me/.config/kage-koe"));
        assert_eq!(
            linux.logs_dir,
            PathBuf::from("/home/me/.local/state/kage-koe/logs")
        );

        let win = OsBaseDirs::for_platform("windows", &|k| {
            (k == "LOCALAPPDATA").then(|| PathBuf::from(r"C:\Users\me\AppData\Local"))
        })
        .unwrap();
        assert!(win.config_dir.ends_with("config"));
        assert!(win.data_dir.ends_with("KageKoe"));
    }

    #[test]
    fn sanitizes_session_slug() {
        assert_eq!(
            sanitize_slug("Revisão Arquitetura #1!"),
            "revis-o-arquitetura--1"
        );
        assert_eq!(sanitize_slug("   "), "session");
    }

    #[test]
    fn allocates_unique_dir_on_same_minute_collision() {
        let root = tempfile::tempdir().unwrap();
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().to_path_buf());
        let at = Utc.with_ymd_and_hms(2026, 12, 5, 14, 30, 0).unwrap();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();

        let dir1 = paths.allocate_session_dir(at, "daily", first);
        std::fs::create_dir_all(&dir1).unwrap();
        std::fs::write(
            dir1.join("metadata.json"),
            format!(r#"{{"session_id":"{first}"}}"#),
        )
        .unwrap();

        assert_eq!(
            paths.allocate_session_dir(at, "daily", first),
            dir1,
            "mesma sessão reutiliza a pasta"
        );
        let dir2 = paths.allocate_session_dir(at, "daily", second);
        assert_ne!(dir2, dir1);
        assert!(dir2
            .to_string_lossy()
            .ends_with(&second.simple().to_string()[..8]));
    }
}
