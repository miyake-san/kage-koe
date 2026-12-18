//! Escrita atômica anti-corrupção (RFC 04 §3.1.4).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::StorageError;

/// Marcador presente no nome de todo arquivo temporário criado aqui (limpo por `recover_on_startup`).
pub(crate) const TEMP_MARKER: &str = ".tmp.";

/// Grava `data` em `target_path` de forma atômica e retorna o SHA-256 (hex) do conteúdo.
///
/// Sequência: arquivo temporário oculto no mesmo diretório → `sync_all` → `rename` → fsync do
/// diretório pai (POSIX). No macOS, `File::sync_all` da std já usa `fcntl(F_FULLFSYNC)`, que
/// força o flush do cache do controlador de disco. Se qualquer passo falhar, o arquivo anterior
/// permanece intacto e o temporário é removido.
pub fn atomic_write_bytes(target_path: &Path, data: &[u8]) -> Result<String, StorageError> {
    let parent = target_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let file_name = target_path
        .file_name()
        .ok_or_else(|| StorageError::InvalidPath(target_path.to_path_buf()))?
        .to_string_lossy();
    fs::create_dir_all(parent)?;

    let short = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let tmp_path = parent.join(format!(
        ".{file_name}{TEMP_MARKER}{}.{short}",
        std::process::id()
    ));

    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, target_path)?;
        sync_dir(parent)
    })();

    if let Err(err) = result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(sha256_hex(data))
}

/// Caminho temporário oculto ao lado de `target`, no mesmo formato usado por
/// [`atomic_write_bytes`]; órfãos são limpos por `recover_on_startup`.
pub(crate) fn temp_path_for(target: &Path) -> std::path::PathBuf {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let short = &uuid::Uuid::new_v4().simple().to_string()[..8];
    parent.join(format!(
        ".{name}{TEMP_MARKER}{}.{short}",
        std::process::id()
    ))
}

/// SHA-256 em hexadecimal minúsculo.
pub fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// SHA-256 de um arquivo, lido em streaming (seguro para áudios grandes).
pub fn sha256_file(path: &Path) -> Result<String, StorageError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> std::io::Result<()> {
    // NTFS persiste a entrada de diretório junto com o `MoveFileEx` do rename.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_content_and_returns_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested/metadata.json");
        let sha = atomic_write_bytes(&target, b"{\"ok\":true}").unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"{\"ok\":true}");
        assert_eq!(sha, sha256_hex(b"{\"ok\":true}"));
        assert_eq!(sha, sha256_file(&target).unwrap());
    }

    #[test]
    fn replaces_existing_file_without_leaving_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("notes.md");
        atomic_write_bytes(&target, b"v1").unwrap();
        atomic_write_bytes(&target, b"v2").unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"v2");
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(TEMP_MARKER))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn sha256_of_empty_input_matches_known_vector() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
