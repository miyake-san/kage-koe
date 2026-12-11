//! Lock advisory não-bloqueante entre instâncias do agendador (RFC 04 §3.4.1).
//!
//! GUI e `kage run-scheduled-exports` nunca executam o mesmo ciclo em paralelo: quem chega
//! depois recebe [`SchedulerError::AlreadyRunning`] e deve encerrar limpo (código 0).
//! O diretório de locks vem por parâmetro (`<root>/_system/locks/` em produção), o que mantém
//! esta crate independente do layout do workspace.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use fs2::FileExt;

use crate::error::SchedulerError;

/// Nome do arquivo de lock dentro do diretório informado.
pub const LOCK_FILE_NAME: &str = "scheduler.lock";

/// Fábrica do lock do agendador.
#[derive(Debug, Clone)]
pub struct SchedulerLock {
    path: PathBuf,
}

impl SchedulerLock {
    /// `lock_dir` é criado se não existir; o arquivo fica em `<lock_dir>/scheduler.lock`.
    pub fn new(lock_dir: impl AsRef<Path>) -> Self {
        Self {
            path: lock_dir.as_ref().join(LOCK_FILE_NAME),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Tenta adquirir o lock exclusivo sem bloquear.
    ///
    /// O lock é liberado quando o guard sai de escopo — e também pelo SO se o processo morrer,
    /// então um crash nunca deixa o agendador travado.
    pub fn try_acquire(&self) -> Result<SchedulerLockGuard, SchedulerError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| SchedulerError::io(dir, e))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&self.path)
            .map_err(|e| SchedulerError::io(&self.path, e))?;
        match file.try_lock_exclusive() {
            Ok(()) => Ok(SchedulerLockGuard {
                file,
                path: self.path.clone(),
            }),
            Err(e) if is_contended(&e) => Err(SchedulerError::AlreadyRunning(self.path.clone())),
            Err(e) => Err(SchedulerError::io(&self.path, e)),
        }
    }
}

fn is_contended(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::WouldBlock
        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

/// Posse do lock; solta ao ser descartado.
#[derive(Debug)]
pub struct SchedulerLockGuard {
    file: File,
    path: PathBuf,
}

impl SchedulerLockGuard {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SchedulerLockGuard {
    fn drop(&mut self) {
        // Falha ao soltar não é acionável: fechar o descritor (logo em seguida) também libera.
        let _ = FileExt::unlock(&self.file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segunda_instancia_recebe_already_running() {
        let dir = tempfile::tempdir().unwrap();
        let locks = dir.path().join("_system").join("locks");

        let primeira = SchedulerLock::new(&locks).try_acquire().unwrap();
        assert!(primeira.path().ends_with(LOCK_FILE_NAME));

        let segunda = SchedulerLock::new(&locks).try_acquire();
        assert!(
            matches!(segunda, Err(SchedulerError::AlreadyRunning(ref p)) if p == primeira.path()),
            "esperava AlreadyRunning, veio {segunda:?}"
        );
    }

    #[test]
    fn lock_e_liberado_quando_o_guard_cai() {
        let dir = tempfile::tempdir().unwrap();
        let lock = SchedulerLock::new(dir.path());

        let guard = lock.try_acquire().unwrap();
        assert!(matches!(
            lock.try_acquire(),
            Err(SchedulerError::AlreadyRunning(_))
        ));
        drop(guard);
        assert!(lock.try_acquire().is_ok(), "lock deve ser reaquirível");
    }

    #[test]
    fn diretorio_de_locks_e_criado_sob_demanda() {
        let dir = tempfile::tempdir().unwrap();
        let fundo = dir.path().join("a").join("b").join("c");
        assert!(!fundo.exists());
        let _guard = SchedulerLock::new(&fundo).try_acquire().unwrap();
        assert!(fundo.join(LOCK_FILE_NAME).is_file());
    }
}
