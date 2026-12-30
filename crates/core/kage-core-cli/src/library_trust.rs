//! Quem pode ter escrito a ONNX Runtime do bundle, e como abri-la sem que ela mude no caminho.
//!
//! O lugar ([`crate::bundle`]) não basta: uma cópia do `KageKoe.app` com a biblioteca trocada mantém
//! válida a assinatura do executável, e a permissão do microfone é dada a essa assinatura. Por isso a
//! biblioteca e cada pasta dela até o `.app` têm de ser do root, sem escrita para mais ninguém, sem
//! link e no volume de `/Applications`: o estado que o `install-macos.sh` deixa, e que um programa
//! sem senha de administrador não consegue criar. O volume importa porque qualquer usuário monta uma
//! imagem de disco com arquivos "do root".
//!
//! **Sem exceção para a assinatura ad hoc.** Ela não alcançaria a permissão do app instalado, mas o
//! `csops(CS_OPS_STATUS)` não a distingue: no macOS 26, o bit `CS_ADHOC` vem zerado, e um programa
//! ad hoc e um com certificado devolvem o mesmo valor.
//!
//! **Entre conferir e abrir.** `/Applications` aceita escrita do grupo `admin`: o `.app` inteiro
//! pode trocar de nome a qualquer momento. A biblioteca é aberta pelo inode conferido
//! (`/.vol/<volume>/<inode>`), não pelo nome: se outra tomar o lugar dela, abre-se a conferida.
//!
//! **O que isto não impede:**
//! - quem já é root, ou quem altera o bundle antes ou durante a instalação;
//! - um programa do usuário que use a chave `KageKoe Local Dev`: o `setup-macos-codesign.sh` a libera
//!   ao `codesign`, que qualquer programa pode chamar. Um executável próprio, assinado com ela e com
//!   o identificador do app, tem a mesma identidade para o macOS, sem passar por esta regra.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use crate::bundle::Location;

/// Só o endereço do volume interessa: é onde o `install-macos.sh` põe o app.
const INSTALL_DIR: &str = "/Applications";
/// A biblioteca, `Frameworks`, `Contents` e o `.app`.
const STEPS: usize = 4;

const ACL_TYPE_EXTENDED: libc::c_int = 0x0000_0100;

extern "C" {
    fn acl_get_link_np(path: *const libc::c_char, kind: libc::c_int) -> *mut libc::c_void;
    fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
}

/// O que a regra olha na biblioteca e em cada pasta dela, sem seguir links.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    path: PathBuf,
    kind: Kind,
    uid: u32,
    mode: u32,
    volume: u64,
    /// Tem uma lista de acesso, seja qual for: a instalação não deixa nenhuma.
    acl: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Folder,
    Link,
    Other,
}

/// O caminho por onde abrir `dylib`, ou por que este processo não pode carregá-la.
pub(crate) fn openable(location: &Location, dylib: &Path) -> Result<PathBuf, String> {
    if !location.may_load(dylib) {
        return Err(format!(
            "{}: não é a ONNX Runtime do KageKoe.app",
            dylib.display()
        ));
    }
    if *location == Location::Outside {
        return Ok(dylib.to_path_buf());
    }
    check(dylib)
}

fn check(dylib: &Path) -> Result<PathBuf, String> {
    let unreadable = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    let library = std::fs::symlink_metadata(dylib).map_err(|e| unreadable(dylib, e))?;
    let install_dir = Path::new(INSTALL_DIR);
    let volume = std::fs::metadata(install_dir)
        .map_err(|e| unreadable(install_dir, e))?
        .dev();
    let mut steps = vec![Step::new(dylib, &library)];
    for folder in dylib.ancestors().skip(1).take(STEPS - 1) {
        let metadata = std::fs::symlink_metadata(folder).map_err(|e| unreadable(folder, e))?;
        steps.push(Step::new(folder, &metadata));
    }
    if let Some(problem) = problem(&steps, volume) {
        return Err(format!(
            "{problem}. O app precisa estar como o `just install-macos` o deixa"
        ));
    }
    // Do mesmo `stat` conferido acima.
    Ok(by_inode(&library))
}

fn by_inode(metadata: &std::fs::Metadata) -> PathBuf {
    PathBuf::from(format!("/.vol/{}/{}", metadata.dev(), metadata.ino()))
}

/// O primeiro motivo para não confiar em `steps`: a biblioteca e, depois, as pastas dela.
fn problem(steps: &[Step], volume: u64) -> Option<String> {
    if steps.len() != STEPS {
        return Some("a ONNX Runtime não está num KageKoe.app completo".to_string());
    }
    steps.iter().enumerate().find_map(|(i, step)| {
        let expected = if i == 0 { Kind::File } else { Kind::Folder };
        let problem = if step.kind == Kind::Link {
            "é um link simbólico".to_string()
        } else if step.kind != expected {
            "não é do tipo esperado".to_string()
        } else if step.volume != volume {
            format!("não está no volume de {INSTALL_DIR}")
        } else if step.uid != 0 {
            format!("pertence ao usuário {}, não ao root", step.uid)
        } else if step.mode & 0o022 != 0 {
            format!(
                "aceita escrita de outros usuários (modo {:o})",
                step.mode & 0o7777
            )
        } else if step.acl {
            "tem uma lista de acesso (ACL)".to_string()
        } else {
            return None;
        };
        Some(format!("{}: {problem}", step.path.display()))
    })
}

impl Step {
    fn new(path: &Path, metadata: &std::fs::Metadata) -> Self {
        let kind = metadata.file_type();
        Self {
            path: path.to_path_buf(),
            kind: if kind.is_symlink() {
                Kind::Link
            } else if kind.is_file() {
                Kind::File
            } else if kind.is_dir() {
                Kind::Folder
            } else {
                Kind::Other
            },
            uid: metadata.uid(),
            mode: metadata.mode(),
            volume: metadata.dev(),
            acl: has_acl(path),
        }
    }
}

/// Na dúvida, `true`.
fn has_acl(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return true;
    };
    // SAFETY: `path` termina em NUL e vive durante a chamada; a lista devolvida só é liberada.
    unsafe {
        let acl = acl_get_link_np(path.as_ptr(), ACL_TYPE_EXTENDED);
        if acl.is_null() {
            return std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOENT);
        }
        acl_free(acl);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::tests::fake_bundle;

    const VOLUME: u64 = 7;

    /// O que o `install-macos.sh` deixa.
    fn installed() -> Vec<Step> {
        let app = "/Applications/KageKoe.app";
        [
            "/Contents/Frameworks/libonnxruntime.dylib",
            "/Contents/Frameworks",
            "/Contents",
            "",
        ]
        .iter()
        .enumerate()
        .map(|(i, name)| Step {
            path: format!("{app}{name}").into(),
            kind: if i == 0 { Kind::File } else { Kind::Folder },
            uid: 0,
            mode: 0o755,
            volume: VOLUME,
            acl: false,
        })
        .collect()
    }

    #[test]
    fn the_installed_app_is_trusted() {
        assert_eq!(problem(&installed(), VOLUME), None);
    }

    /// Cada defeito, na biblioteca e em cada pasta, reprova sozinho e aponta o passo.
    #[test]
    fn one_wrong_step_is_enough_to_refuse() {
        type Change = fn(&mut Step);
        let changes: [(&str, Change); 8] = [
            ("pertence ao usuário 501", |s| s.uid = 501),
            ("escrita", |s| s.mode = 0o775),
            ("escrita", |s| s.mode = 0o757),
            ("link", |s| s.kind = Kind::Link),
            ("tipo", |s| s.kind = Kind::Other),
            ("tipo", |s| {
                s.kind = match s.kind {
                    Kind::File => Kind::Folder,
                    _ => Kind::File,
                }
            }),
            ("volume", |s| s.volume = VOLUME + 1),
            ("ACL", |s| s.acl = true),
        ];
        for i in 0..STEPS {
            for (expected, change) in changes {
                let mut steps = installed();
                change(&mut steps[i]);
                let problem = problem(&steps, VOLUME).unwrap_or_default();
                assert!(problem.contains(expected), "{i} {expected}: {problem}");
                let path = format!("{}: ", steps[i].path.display());
                assert!(problem.starts_with(&path), "{i} {expected}: {problem}");
            }
        }
        for missing in 0..STEPS {
            assert!(problem(&installed()[..missing], VOLUME).is_some());
        }
    }

    #[test]
    fn a_copy_made_by_the_user_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let contents = fake_bundle(root.path());
        let own = contents.join("Frameworks/libonnxruntime.dylib");
        let error = check(&own).unwrap_err();
        assert!(error.contains("libonnxruntime.dylib: "), "{error}");
        assert!(error.contains("install-macos"), "{error}");
    }

    /// Outra biblioteca no lugar da conferida não é aberta.
    #[test]
    fn the_inode_outlives_a_swap() {
        let root = tempfile::tempdir().unwrap();
        let app = fake_bundle(root.path()).parent().unwrap().to_path_buf();
        let own = app.join("Contents/Frameworks/libonnxruntime.dylib");
        let opened = by_inode(&own.symlink_metadata().unwrap());
        std::fs::rename(&app, root.path().join("antigo.app")).unwrap();
        fake_bundle(root.path());
        std::fs::write(&own, "trocada").unwrap();
        assert_eq!(std::fs::read(&opened).unwrap(), b"x");
    }

    #[test]
    fn the_place_is_checked_before_anything_else() {
        let planted = Path::new("/x/libonnxruntime.dylib");
        let error = openable(&Location::Inside(None), planted).unwrap_err();
        assert!(error.contains("não é a ONNX Runtime do KageKoe.app"));
        assert_eq!(openable(&Location::Outside, planted).unwrap(), planted);
    }

    /// Depois do `just install-macos`:
    /// `cargo test -p kage-core-cli --lib the_library_of_a_real_app -- --ignored`. Outra biblioteca,
    /// em `<app>/Contents/<pasta>/`, por `KAGE_TEST_INSTALLED_DYLIB`.
    #[test]
    #[ignore = "exige um app instalado"]
    fn the_library_of_a_real_app_is_trusted() {
        let dylib = std::env::var_os("KAGE_TEST_INSTALLED_DYLIB").unwrap_or_else(|| {
            "/Applications/KageKoe.app/Contents/Frameworks/libonnxruntime.dylib".into()
        });
        check(Path::new(&dylib)).unwrap();
    }

    #[test]
    fn access_lists_are_seen() {
        let root = tempfile::tempdir().unwrap();
        assert!(!has_acl(root.path()));
        let status = std::process::Command::new("/bin/chmod")
            .args(["+a", "everyone allow add_file"])
            .arg(root.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(has_acl(root.path()));
    }
}
