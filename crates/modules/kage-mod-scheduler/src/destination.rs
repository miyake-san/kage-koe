//! Destinos de exportação. Nesta onda só existe `LocalFolder` (RFC 04 §3.4.4); S3, SFTP, WebDAV
//! e Webhook entram depois implementando a mesma trait [`ExportWriter`].

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::SchedulerError;

/// Resultado de uma gravação bem-sucedida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenArtifact {
    /// Onde ficou (caminho final, para `export_artifact_hashes.remote_location`).
    pub location: String,
    pub bytes_written: u64,
    /// SHA-256 (hex) dos bytes **realmente gravados**.
    pub content_sha256: String,
}

/// Porta de escrita de um destino.
pub trait ExportWriter: Send + Sync {
    /// Identificador estável do destino (entra na chave de `export_artifact_hashes`). Nunca
    /// carrega segredo: no máximo um hash do endereço.
    fn fingerprint(&self) -> String;

    /// Grava o conteúdo de `source` em `relative` (caminho relativo ao destino).
    fn write(&self, relative: &Path, source: &Path) -> Result<WrittenArtifact, SchedulerError>;
}

/// Pasta local (cobre iCloud Drive, Dropbox, NAS montado, Syncthing…).
///
/// A cópia é atômica: o conteúdo vai para um arquivo temporário na **mesma pasta** e só então é
/// renomeado para o nome final. Clientes de sincronização nunca enxergam um arquivo pela metade
/// e uma falha no meio da cópia não corrompe uma exportação anterior.
#[derive(Debug, Clone)]
pub struct LocalFolderDestination {
    root: PathBuf,
}

impl LocalFolderDestination {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl ExportWriter for LocalFolderDestination {
    fn fingerprint(&self) -> String {
        let digest = Sha256::digest(self.root.to_string_lossy().as_bytes());
        format!("local:{}", hex(&digest[..8]))
    }

    fn write(&self, relative: &Path, source: &Path) -> Result<WrittenArtifact, SchedulerError> {
        ensure_safe_relative(relative)?;

        std::fs::create_dir_all(&self.root).map_err(|e| SchedulerError::io(&self.root, e))?;
        let target = self.root.join(relative);
        let parent = target.parent().unwrap_or(&self.root).to_path_buf();
        std::fs::create_dir_all(&parent).map_err(|e| SchedulerError::io(&parent, e))?;

        // Defesa em profundidade contra symlinks dentro da pasta de destino que apontem para fora.
        let canonical_root = self
            .root
            .canonicalize()
            .map_err(|e| SchedulerError::io(&self.root, e))?;
        let canonical_parent = parent
            .canonicalize()
            .map_err(|e| SchedulerError::io(&parent, e))?;
        if !canonical_parent.starts_with(&canonical_root) {
            return Err(SchedulerError::Destination(format!(
                "`{}` escaparia da pasta de destino",
                relative.display()
            )));
        }
        if target.is_dir() {
            return Err(SchedulerError::Destination(format!(
                "`{}` já existe e é uma pasta",
                target.display()
            )));
        }

        let file_name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let temp = parent.join(format!(".{file_name}.{}.tmp", Uuid::new_v4().simple()));

        match copy_with_hash(source, &temp) {
            Ok((bytes_written, content_sha256)) => {
                if let Err(e) = std::fs::rename(&temp, &target) {
                    let _ = std::fs::remove_file(&temp);
                    return Err(SchedulerError::io(&target, e));
                }
                Ok(WrittenArtifact {
                    location: target.to_string_lossy().into_owned(),
                    bytes_written,
                    content_sha256,
                })
            }
            Err(e) => {
                // Sem deixar lixo `.tmp` para trás.
                let _ = std::fs::remove_file(&temp);
                Err(e)
            }
        }
    }
}

/// Só aceita caminhos relativos formados por componentes normais.
fn ensure_safe_relative(relative: &Path) -> Result<(), SchedulerError> {
    let ok = relative.components().count() > 0
        && relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
    if ok {
        Ok(())
    } else {
        Err(SchedulerError::Destination(format!(
            "caminho relativo inválido: `{}`",
            relative.display()
        )))
    }
}

fn copy_with_hash(source: &Path, temp: &Path) -> Result<(u64, String), SchedulerError> {
    let mut input = File::open(source).map_err(|e| SchedulerError::io(source, e))?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .map_err(|e| SchedulerError::io(temp, e))?;

    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(|e| SchedulerError::io(source, e))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        output
            .write_all(&buffer[..read])
            .map_err(|e| SchedulerError::io(temp, e))?;
        total += read as u64;
    }
    // Garante que os bytes estão no disco antes de o rename publicar o arquivo.
    output.sync_all().map_err(|e| SchedulerError::io(temp, e))?;
    Ok((total, hex(&hasher.finalize())))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fonte(dir: &Path, nome: &str, conteudo: &[u8]) -> PathBuf {
        let caminho = dir.join(nome);
        std::fs::write(&caminho, conteudo).unwrap();
        caminho
    }

    fn sem_tmp(dir: &Path) -> bool {
        std::fs::read_dir(dir)
            .unwrap()
            .all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp"))
    }

    #[test]
    fn copia_atomica_cria_subpastas_e_devolve_hash() {
        let dir = tempfile::tempdir().unwrap();
        let origem = fonte(dir.path(), "summary.md", b"ola mundo");
        let destino = LocalFolderDestination::new(dir.path().join("saida"));

        let escrito = destino
            .write(&PathBuf::from("2026").join("03").join("a.md"), &origem)
            .unwrap();

        let final_path = dir.path().join("saida/2026/03/a.md");
        assert_eq!(std::fs::read(&final_path).unwrap(), b"ola mundo");
        assert_eq!(escrito.bytes_written, 9);
        // SHA-256("ola mundo") calculado independentemente.
        assert_eq!(escrito.content_sha256, hex(&Sha256::digest(b"ola mundo")));
        assert_eq!(escrito.location, final_path.to_string_lossy());
        assert!(
            sem_tmp(final_path.parent().unwrap()),
            "nenhum .tmp restante"
        );
    }

    #[test]
    fn sobrescreve_atomicamente_arquivo_existente() {
        let dir = tempfile::tempdir().unwrap();
        let destino = LocalFolderDestination::new(dir.path().join("saida"));
        let v1 = fonte(dir.path(), "v1.md", b"versao 1");
        let v2 = fonte(dir.path(), "v2.md", b"versao 2 maior");

        destino.write(Path::new("a.md"), &v1).unwrap();
        destino.write(Path::new("a.md"), &v2).unwrap();

        assert_eq!(
            std::fs::read(dir.path().join("saida/a.md")).unwrap(),
            b"versao 2 maior"
        );
        assert!(sem_tmp(&dir.path().join("saida")));
    }

    #[test]
    fn falha_na_origem_nao_deixa_tmp_nem_arquivo_final() {
        let dir = tempfile::tempdir().unwrap();
        let destino = LocalFolderDestination::new(dir.path().join("saida"));

        let erro = destino
            .write(Path::new("a.md"), &dir.path().join("nao-existe.md"))
            .unwrap_err();
        assert!(matches!(erro, SchedulerError::Io { .. }));
        assert!(!dir.path().join("saida/a.md").exists());
        assert!(sem_tmp(&dir.path().join("saida")));
    }

    #[test]
    fn alvo_que_e_pasta_e_recusado_sem_tocar_em_nada() {
        // O alvo é uma pasta: a cópia nem começa e nada é tocado.
        let dir = tempfile::tempdir().unwrap();
        let destino = LocalFolderDestination::new(dir.path().join("saida"));
        std::fs::create_dir_all(dir.path().join("saida/a.md")).unwrap();
        let origem = fonte(dir.path(), "x.md", b"x");

        assert!(matches!(
            destino.write(Path::new("a.md"), &origem),
            Err(SchedulerError::Destination(_))
        ));
        assert!(dir.path().join("saida/a.md").is_dir());
    }

    #[test]
    fn rejeita_caminhos_que_escapam_da_pasta() {
        let dir = tempfile::tempdir().unwrap();
        let origem = fonte(dir.path(), "x.md", b"x");
        let destino = LocalFolderDestination::new(dir.path().join("saida"));

        for ruim in ["../fora.md", "/abs/fora.md", "a/../../fora.md", ""] {
            assert!(
                matches!(
                    destino.write(Path::new(ruim), &origem),
                    Err(SchedulerError::Destination(_))
                ),
                "deveria rejeitar {ruim:?}"
            );
        }
        assert!(!dir.path().join("fora.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_apontando_para_fora_e_recusado() {
        let dir = tempfile::tempdir().unwrap();
        let fora = dir.path().join("fora");
        std::fs::create_dir_all(&fora).unwrap();
        let raiz = dir.path().join("saida");
        std::fs::create_dir_all(&raiz).unwrap();
        std::os::unix::fs::symlink(&fora, raiz.join("atalho")).unwrap();
        let origem = fonte(dir.path(), "x.md", b"x");

        let destino = LocalFolderDestination::new(&raiz);
        assert!(matches!(
            destino.write(&PathBuf::from("atalho").join("a.md"), &origem),
            Err(SchedulerError::Destination(_))
        ));
        assert!(!fora.join("a.md").exists());
    }

    #[test]
    fn fingerprint_e_estavel_e_distingue_destinos() {
        let a = LocalFolderDestination::new("/tmp/a");
        let b = LocalFolderDestination::new("/tmp/b");
        assert_eq!(
            a.fingerprint(),
            LocalFolderDestination::new("/tmp/a").fingerprint()
        );
        assert_ne!(a.fingerprint(), b.fingerprint());
        assert!(a.fingerprint().starts_with("local:"));
        assert!(!a.fingerprint().contains("/tmp"), "não vaza o caminho");
    }
}
