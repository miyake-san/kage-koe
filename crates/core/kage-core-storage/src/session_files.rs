//! Leitura defensiva dos arquivos de uma sessão.
//!
//! A pasta da sessão é editável por fora (Finder, Obsidian, sincronizadores), então nada nela é
//! confiável: links simbólicos podem apontar para qualquer lugar, um FIFO travaria a leitura e um
//! arquivo enorme esgotaria a memória.

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use crate::paths::WorkspacePaths;
use crate::StorageError;

/// Teto de leitura (e de escrita, em `bookmarks.json`) de um arquivo de texto da sessão. Uma
/// transcrição de várias horas fica na casa de poucos MiB.
pub(crate) const MAX_SESSION_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Pastas reais (sem links) onde o conteúdo das sessões pode estar: a raiz do workspace e
/// `recordings/`, que o usuário pode ter ligado a outro disco.
pub(crate) struct SessionFiles {
    bases: Vec<PathBuf>,
}

impl SessionFiles {
    pub(crate) fn new(paths: &WorkspacePaths) -> Result<Self, StorageError> {
        let mut bases = vec![fs::canonicalize(&paths.root_dir)?];
        // `recordings/` pode faltar (disco externo desmontado): os arquivos das sessões aparecem
        // como ausentes, e o detalhe ainda sai do índice.
        bases.extend(fs::canonicalize(&paths.recordings_dir));
        Ok(Self { bases })
    }

    /// `path` existe e, com os links resolvidos, fica dentro do workspace?
    /// `Ok(None)` quando não há nada no caminho; um link quebrado é erro, não ausência.
    fn resolve(&self, path: &Path) -> Result<Option<PathBuf>, StorageError> {
        let real = match fs::canonicalize(path) {
            Ok(real) => real,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
                    Err(StorageError::CorruptedFile(format!(
                        "{} é um link simbólico quebrado",
                        path.display()
                    )))
                } else {
                    Ok(None)
                };
            }
            Err(e) => return Err(e.into()),
        };
        if self.bases.iter().any(|base| real.starts_with(base)) {
            Ok(Some(real))
        } else {
            Err(StorageError::InvalidPath(path.to_path_buf()))
        }
    }

    /// Garante que a pasta da sessão existe e fica dentro do workspace.
    pub(crate) fn check_session_dir(&self, dir: &Path) -> Result<(), StorageError> {
        match self.resolve(dir)? {
            Some(real) if real.is_dir() => Ok(()),
            _ => Err(StorageError::InvalidPath(dir.to_path_buf())),
        }
    }

    /// Conteúdo de um arquivo de texto da sessão; `Ok(None)` quando ele não existe. Um link
    /// simbólico só é seguido se o destino estiver dentro do workspace.
    pub(crate) fn read(&self, path: &Path) -> Result<Option<Vec<u8>>, StorageError> {
        let Some(real) = self.resolve(path)? else {
            return Ok(None);
        };
        // Antes de abrir: `open` num FIFO bloquearia até aparecer um escritor.
        if !fs::metadata(&real)?.is_file() {
            return Err(StorageError::CorruptedFile(format!(
                "{} não é um arquivo regular",
                path.display()
            )));
        }
        let mut bytes = Vec::new();
        File::open(&real)?
            .take(MAX_SESSION_FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_SESSION_FILE_BYTES {
            return Err(StorageError::CorruptedFile(format!(
                "{} passa do limite de {} MiB",
                path.display(),
                MAX_SESSION_FILE_BYTES / (1024 * 1024)
            )));
        }
        Ok(Some(bytes))
    }
}

/// `path` é um arquivo regular, sem ser link simbólico?
pub(crate) fn is_real_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}
