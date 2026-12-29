//! Trava de "sessão em uso": impede a recuperação de mexer numa sessão que alguém ainda grava,
//! transcreve ou converte.
//!
//! Cada sessão tem um arquivo vazio em `_system/session-locks/<id>.lock`, travado com
//! `File::try_lock` enquanto o [`SessionLease`] existir. O sistema solta a trava se o processo
//! morrer. Ela vale por arquivo aberto: outro `try_hold` da mesma sessão falha mesmo no processo do
//! dono. O arquivo fica fora da pasta da sessão porque lá ele apareceria para o usuário e os
//! sincronizadores, e a trava precisa existir antes da pasta.
//!
//! **Apagar sem dar dois donos (Unix).** O dono apaga o arquivo **antes** de soltar a trava. Quem já
//! tinha aberto o arquivo antigo consegue travá-lo depois disso, mas então o caminho não leva mais a
//! ele ([`is_current`]), e a tentativa recomeça. Só o dono do arquivo que está no caminho o apaga,
//! então, enquanto houver dono, todos os outros disputam o mesmo arquivo. Fora do Unix a std estável
//! não identifica o arquivo aberto, e por isso ele não é apagado: sobra um arquivo vazio por sessão.
//!
//! **Trabalho que sobrevive a quem chamou.** Largar um future não para a thread que ele iniciou (a
//! conversão para FLAC). Por isso ela leva um clone do lease, que [`hold_or_share`] acha em [`LIVE`]
//! sem que o dono precise passá-lo adiante.
//!
//! Os arquivos são abertos com `O_CLOEXEC` (sem herança no Windows), então um processo filho não
//! segura a trava depois que o pai morre.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use kage_core_bus::SessionId;

use crate::paths::WorkspacePaths;
use crate::StorageError;

const LOCKS_DIR: &str = "session-locks";
const LOCK_EXT: &str = "lock";
const LOCK_POLL: Duration = Duration::from_millis(5);
/// Cada nova tentativa exige que um dono tenha saído no meio da anterior.
const MAX_ATTEMPTS: usize = 16;

/// As travas que este processo tem agora, pelo caminho do arquivo.
static LIVE: Mutex<BTreeMap<PathBuf, Weak<HeldLock>>> = Mutex::new(BTreeMap::new());

fn live() -> MutexGuard<'static, BTreeMap<PathBuf, Weak<HeldLock>>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Enquanto existir (ou algum clone dele), a sessão está em uso e a recuperação não mexe nela.
#[derive(Debug, Clone)]
#[must_use = "a trava é solta quando o lease é largado"]
pub struct SessionLease {
    held: Arc<HeldLock>,
}

impl SessionLease {
    /// Uma conversão por vez entre os clones: quem finaliza de novo depois de um cancelamento espera
    /// a anterior acabar. Bloqueante.
    pub(crate) fn converting(&self) -> MutexGuard<'_, ()> {
        self.held
            .converting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
struct HeldLock {
    file: File,
    path: PathBuf,
    converting: Mutex<()>,
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        // Antes de o arquivo poder ter outro dono, para não tirar o registro dele.
        live().remove(&self.path);
        // Sempre antes do `unlock`; ver o comentário do módulo.
        #[cfg(unix)]
        if is_current(&self.file, &self.path) {
            let _ = fs::remove_file(&self.path);
        }
        // Explícito: fechar o arquivo não bastaria se um filho recém-criado ainda não fez o `exec`.
        let _ = self.file.unlock();
    }
}

fn lock_path(paths: &WorkspacePaths, session_id: SessionId) -> PathBuf {
    paths
        .system_dir
        .join(LOCKS_DIR)
        .join(format!("{session_id}.{LOCK_EXT}"))
}

/// Tenta pegar a trava sem esperar. `None` = a sessão está em uso.
pub(crate) fn try_hold(
    paths: &WorkspacePaths,
    session_id: SessionId,
) -> Result<Option<SessionLease>, StorageError> {
    let path = lock_path(paths, session_id);
    fs::create_dir_all(paths.system_dir.join(LOCKS_DIR))?;
    for _ in 0..MAX_ATTEMPTS {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        match file.try_lock() {
            Ok(()) if is_current(&file, &path) => {
                let held = Arc::new(HeldLock {
                    file,
                    path: path.clone(),
                    converting: Mutex::new(()),
                });
                live().insert(path, Arc::downgrade(&held));
                return Ok(Some(SessionLease { held }));
            }
            // O dono anterior apagou este arquivo entre o `open` e o `try_lock`.
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    Ok(None)
}

/// Para quem finaliza: um clone da trava que este processo já tem ou, se ninguém a tem, uma nova.
/// `None` = está com outro processo ou não pôde ser criada, e a finalização segue assim mesmo.
pub(crate) fn hold_or_share(paths: &WorkspacePaths, session_id: SessionId) -> Option<SessionLease> {
    let shared = live()
        .get(&lock_path(paths, session_id))
        .and_then(Weak::upgrade);
    match shared {
        Some(held) => Some(SessionLease { held }),
        None => try_hold(paths, session_id).ok().flatten(),
    }
}

/// Como [`try_hold`], esperando até `timeout` (bloqueante: chame fora do runtime async).
pub(crate) fn hold_within(
    paths: &WorkspacePaths,
    session_id: SessionId,
    timeout: Duration,
) -> Result<Option<SessionLease>, StorageError> {
    let deadline = Instant::now() + timeout;
    loop {
        let lease = try_hold(paths, session_id)?;
        if lease.is_some() || Instant::now() >= deadline {
            return Ok(lease);
        }
        std::thread::sleep(LOCK_POLL);
    }
}

/// Apaga os arquivos que um processo morto deixou e que nenhuma pasta de sessão explica (ele morreu
/// antes do `metadata.json`). Os de `is_recent` ficam: o dono pode estar entre criar e travar.
pub(crate) fn sweep(paths: &WorkspacePaths, is_recent: impl Fn(&Path) -> bool) {
    let Ok(entries) = fs::read_dir(paths.system_dir.join(LOCKS_DIR)) else {
        return;
    };
    for path in entries.filter_map(Result::ok).map(|e| e.path()) {
        let id = path
            .file_stem()
            .filter(|_| path.extension().is_some_and(|ext| ext == LOCK_EXT))
            .and_then(|stem| stem.to_str()?.parse::<SessionId>().ok());
        if let Some(id) = id.filter(|_| !is_recent(&path)) {
            // Pegar e largar a trava apaga o arquivo; o de uma sessão em uso não é tocado.
            drop(try_hold(paths, id));
        }
    }
}

/// O arquivo aberto ainda é o que está em `path`?
#[cfg(unix)]
fn is_current(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (file.metadata(), fs::symlink_metadata(path)) {
        (Ok(open), Ok(on_path)) => open.dev() == on_path.dev() && open.ino() == on_path.ino(),
        _ => false,
    }
}

/// Fora do Unix o arquivo nunca é apagado.
#[cfg(not(unix))]
fn is_current(_file: &File, _path: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests;
