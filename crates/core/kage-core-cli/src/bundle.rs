//! Onde este executável está: solto ou dentro do `KageKoe.app`.
//!
//! O app e o `kage-core` do bundle são assinados com `disable-library-validation`, sem o qual o
//! macOS recusa a ONNX Runtime (o certificado local não tem Team ID). Uma biblioteca carregada por
//! eles herda a permissão do microfone. Por isso, dentro do bundle só vale a biblioteca do próprio
//! bundle: `ORT_DYLIB_PATH`, `config.toml` e `_system/` são ignorados.
//!
//! **Como a decisão é tomada.** A feature `bundle`, ligada pelo `scripts/build-macos.sh`, decide na
//! compilação: nada no ambiente nem no disco faz um executável desses aceitar outra biblioteca. Sem
//! ela, um executável numa pasta com a forma de um bundle também é tratado como se estivesse nele.
//! O caminho vem do kernel, não do `current_exe()`, que no macOS repete o caminho usado para abrir o
//! programa: um link simbólico, que poderia ser trocado depois. Na dúvida, nenhuma biblioteca.
//!
//! Aqui se decide só o lugar. Uma cópia do bundle inteiro com a biblioteca trocada passa por esta
//! regra; quem a recusa é o módulo `library_trust`, que confere quem pode ter escrito o arquivo.

use std::path::{Path, PathBuf};

const CONTENTS: &str = "Contents";
const ORT_DYLIB: &str = "Frameworks/libonnxruntime.dylib";
const SILERO_MODEL: &str = "Resources/silero_vad.onnx";
const HELPERS: &str = "Helpers";

/// De onde este processo pode carregar código e modelos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// Fora de um bundle: valem as variáveis, o `config.toml` e o workspace.
    Outside,
    /// Num bundle, com a pasta `Contents` já resolvida. `None`: não deu para saber onde o
    /// executável está, e nenhuma biblioteca pode ser carregada.
    Inside(Option<PathBuf>),
}

impl Location {
    /// A deste processo.
    pub fn current() -> Self {
        Self::of(running_executable().as_deref(), cfg!(feature = "bundle"))
    }

    /// `for_bundle`: o executável foi compilado para o bundle, esteja onde estiver.
    pub fn of(exe: Option<&Path>, for_bundle: bool) -> Self {
        let Some(exe) = exe.and_then(|exe| exe.canonicalize().ok()) else {
            return Self::Inside(None);
        };
        match contents_dir(&exe) {
            Some(contents) => Self::Inside(Some(contents)),
            None if for_bundle => Self::Inside(None),
            None => Self::Outside,
        }
    }

    /// A ONNX Runtime do bundle, se estiver lá.
    pub fn onnxruntime(&self) -> Option<PathBuf> {
        self.own_file(ORT_DYLIB)
    }

    /// O modelo Silero do bundle, se estiver lá.
    pub fn silero_model(&self) -> Option<PathBuf> {
        self.own_file(SILERO_MODEL)
    }

    /// Este processo pode carregar `dylib`?
    pub fn may_load(&self, dylib: &Path) -> bool {
        *self == Self::Outside || self.onnxruntime().is_some_and(|own| own == dylib)
    }

    /// Um arquivo de verdade do bundle: um link para fora dele não serve.
    fn own_file(&self, name: &str) -> Option<PathBuf> {
        let Self::Inside(Some(contents)) = self else {
            return None;
        };
        let path = contents.join(name);
        (path.is_file() && path.canonicalize().ok()? == path).then_some(path)
    }
}

/// `…/Contents`, se `exe` (sem links) está em `…/Contents/<pasta>/`.
fn contents_dir(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    let name = contents.file_name()?;
    name.eq_ignore_ascii_case(CONTENTS)
        .then(|| contents.to_path_buf())
}

/// Onde procurar o executável auxiliar `name`: em `Contents/Helpers`, para um `exe` num bundle;
/// senão, ao lado dele. Segue links: as CLIs são chamadas por `/usr/local/bin`.
pub fn helper_path(exe: &Path, name: &str) -> PathBuf {
    let exe = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    match contents_dir(&exe) {
        Some(contents) => contents.join(HELPERS).join(name),
        None => exe.with_file_name(name),
    }
}

#[cfg(target_os = "macos")]
fn running_executable() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;

    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: o buffer é válido e gravável pelo tamanho informado durante a chamada.
    let length = unsafe {
        libc::proc_pidpath(
            libc::getpid(),
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
        )
    };
    let length = usize::try_from(length).ok().filter(|&n| n > 0)?;
    buffer.truncate(length);
    Some(PathBuf::from(std::ffi::OsString::from_vec(buffer)))
}

#[cfg(not(target_os = "macos"))]
fn running_executable() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn touch(path: &Path) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
        path.to_path_buf()
    }

    /// Um bundle completo em `root`; devolve a pasta `Contents`, sem links.
    pub(crate) fn fake_bundle(root: &Path) -> PathBuf {
        let contents = root.canonicalize().unwrap().join("KageKoe.app/Contents");
        for file in [
            "MacOS/KageKoe",
            "MacOS/kage-core",
            "Helpers/kage-worker-stt",
            ORT_DYLIB,
            SILERO_MODEL,
        ] {
            touch(&contents.join(file));
        }
        contents
    }

    #[test]
    fn both_executables_of_the_bundle_use_its_files() {
        let root = tempfile::tempdir().unwrap();
        let contents = fake_bundle(root.path());
        for exe in ["MacOS/KageKoe", "MacOS/kage-core"] {
            for for_bundle in [true, false] {
                let location = Location::of(Some(&contents.join(exe)), for_bundle);
                assert_eq!(location, Location::Inside(Some(contents.clone())));
                assert_eq!(location.onnxruntime(), Some(contents.join(ORT_DYLIB)));
                assert_eq!(location.silero_model(), Some(contents.join(SILERO_MODEL)));
            }
        }
    }

    #[test]
    fn outside_a_bundle_any_library_may_be_loaded() {
        let root = tempfile::tempdir().unwrap();
        let exe = touch(&root.path().join("target/release/kage-core"));
        let location = Location::of(Some(&exe), false);
        assert_eq!(location, Location::Outside);
        assert_eq!(location.onnxruntime(), None);
        assert!(location.may_load(Path::new("/x/ort.dylib")));
    }

    #[test]
    fn in_doubt_no_library_may_be_loaded() {
        let root = tempfile::tempdir().unwrap();
        // Compilado para o bundle e copiado para uma pasta qualquer, com uma biblioteca ao lado.
        let moved = touch(&root.path().join("x/MacOS/kage-core"));
        let planted = touch(&root.path().join("x").join(ORT_DYLIB));
        for (exe, for_bundle) in [
            (Some(moved.as_path()), true),
            (None, true),
            (None, false),
            (Some(Path::new("/nao/existe/kage-core")), false),
        ] {
            let location = Location::of(exe, for_bundle);
            assert_eq!(location, Location::Inside(None), "{exe:?}");
            assert_eq!(location.onnxruntime(), None);
            assert!(!location.may_load(&planted));
        }
    }

    #[test]
    fn inside_only_its_own_library_may_be_loaded() {
        let root = tempfile::tempdir().unwrap();
        let contents = fake_bundle(root.path());
        let location = Location::Inside(Some(contents.clone()));
        let own = contents.join(ORT_DYLIB);
        assert!(location.may_load(&own));
        let planted = touch(&root.path().join("ort.dylib"));
        assert!(!location.may_load(&planted));
        assert!(!location.may_load(&contents.join("Frameworks/../../../ort.dylib")));

        std::fs::remove_file(&own).unwrap();
        assert!(!location.may_load(&own), "ausente");
    }

    #[cfg(unix)]
    #[test]
    fn links_neither_hide_the_bundle_nor_lead_out_of_it() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let contents = fake_bundle(root.path());
        let link = root.path().join("bin/kage-core");
        std::fs::create_dir(root.path().join("bin")).unwrap();
        symlink(contents.join("MacOS/kage-core"), &link).unwrap();
        let location = Location::of(Some(&link), false);
        assert_eq!(location, Location::Inside(Some(contents.clone())));
        assert_eq!(
            helper_path(&link, "kage-worker-stt"),
            contents.join("Helpers/kage-worker-stt")
        );

        // A biblioteca, ou a pasta dela, trocada por um link.
        let planted = touch(&root.path().join("fora/libonnxruntime.dylib"));
        let own = contents.join(ORT_DYLIB);
        std::fs::remove_file(&own).unwrap();
        symlink(&planted, &own).unwrap();
        assert_eq!(location.onnxruntime(), None);
        std::fs::remove_file(&own).unwrap();
        std::fs::remove_dir(contents.join("Frameworks")).unwrap();
        symlink(root.path().join("fora"), contents.join("Frameworks")).unwrap();
        assert_eq!(location.onnxruntime(), None);
        assert!(!location.may_load(&own) && !location.may_load(&planted));
    }

    #[test]
    fn helpers_are_next_to_a_loose_executable() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap();
        let exe = touch(&dir.join("target/release/kage-core"));
        assert_eq!(
            helper_path(&exe, "kage-worker-stt"),
            dir.join("target/release/kage-worker-stt")
        );
    }

    #[test]
    fn the_running_test_is_found_and_is_outside() {
        let exe = running_executable().unwrap();
        assert_eq!(
            exe.canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
        let expected = if cfg!(feature = "bundle") {
            Location::Inside(None)
        } else {
            Location::Outside
        };
        assert_eq!(Location::current(), expected);
    }
}
