//! Marcadores de uma sessão (`bookmarks.json`, `schema_version = 1`).
//!
//! O arquivo é a única cópia dos marcadores: eles não vão para o índice. Só [`add`] o escreve;
//! finalização, retranscrição e recuperação não tocam nele.
//!
//! Acrescentar um marcador é ler, inserir e regravar. A trava de arquivo `_system/bookmarks.lock`
//! cobre os três passos e vale entre chamadas, entre `SqliteSessionStore` do mesmo processo e
//! entre processos (app e CLI). O sistema a solta se o processo morrer.
//!
//! **Todo campo novo exige subir [`BOOKMARKS_SCHEMA_VERSION`]**, mesmo opcional. Como cada
//! acréscimo regrava o arquivo inteiro, um binário antigo apagaria em silêncio um campo que não
//! conhece; com a versão nova, ele recusa o arquivo e não mexe nele.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use kage_core_bus::SessionId;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::atomic::atomic_write_bytes;
use crate::paths::WorkspacePaths;
use crate::session_files::{SessionFiles, MAX_SESSION_FILE_BYTES};
use crate::StorageError;

/// Versão de `bookmarks.json`. Suba a cada campo novo: versões antigas regravam o arquivo sem ele.
pub const BOOKMARKS_SCHEMA_VERSION: u32 = 1;

pub(crate) const BOOKMARKS_FILE: &str = "bookmarks.json";
const LOCK_FILE: &str = "bookmarks.lock";
/// Espera máxima pela trava: outro processo parado não pode prender quem marca para sempre.
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const LOCK_POLL: Duration = Duration::from_millis(5);

/// Um ponto marcado na sessão.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: Uuid,
    /// Posição na linha do tempo da sessão, em milissegundos desde o início.
    pub timestamp_ms: u64,
    /// Sem espaços nas pontas; `None` quando vazio.
    #[serde(default)]
    pub label: Option<String>,
    /// Quando o marcador foi criado.
    pub created_at: DateTime<Utc>,
}

/// Conteúdo de `bookmarks.json`, em ordem de `timestamp_ms`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarksFile {
    pub schema_version: u32,
    pub session_id: SessionId,
    pub bookmarks: Vec<Bookmark>,
}

/// Só a versão, para reconhecer um arquivo de uma versão futura mesmo que o resto tenha mudado.
#[derive(Deserialize)]
struct VersionOnly {
    schema_version: u32,
}

/// Tenta pegar a trava dos marcadores sem esperar. Largar o `File` a solta.
pub(crate) fn try_lock(paths: &WorkspacePaths) -> Result<Option<File>, StorageError> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.system_dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

fn lock(paths: &WorkspacePaths, timeout: Duration) -> Result<File, StorageError> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(guard) = try_lock(paths)? {
            return Ok(guard);
        }
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                ErrorKind::TimedOut,
                format!(
                    "{BOOKMARKS_FILE} está em uso por outra gravação de marcador; tente de novo"
                ),
            )
            .into());
        }
        std::thread::sleep(LOCK_POLL);
    }
}

/// Lê os marcadores em ordem de tempo; lista vazia quando o arquivo não existe. Não precisa da
/// trava: a escrita é atômica.
pub(crate) fn read(
    files: &SessionFiles,
    dir: &Path,
    session_id: SessionId,
) -> Result<Vec<Bookmark>, StorageError> {
    let path = dir.join(BOOKMARKS_FILE);
    let invalid = |why: String| StorageError::CorruptedFile(format!("{}: {why}", path.display()));

    // Um link seria trocado por um arquivo comum na próxima escrita; quebrado, passaria por ausente.
    match fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(invalid("é um link simbólico".into()));
        }
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let Some(bytes) = files.read(&path)? else {
        return Ok(Vec::new());
    };
    let version: VersionOnly =
        serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()))?;
    if version.schema_version != BOOKMARKS_SCHEMA_VERSION {
        return Err(invalid(format!(
            "schema_version {} não suportada",
            version.schema_version
        )));
    }
    let mut file: BookmarksFile =
        serde_json::from_slice(&bytes).map_err(|e| invalid(e.to_string()))?;
    if file.session_id != session_id {
        return Err(invalid(format!("pertence à sessão {}", file.session_id)));
    }
    file.bookmarks.sort_by_key(|b| b.timestamp_ms);
    Ok(file.bookmarks)
}

/// Acrescenta um marcador (bloqueante: chame fora do runtime async). Um `bookmarks.json` que não
/// pode ser lido devolve erro e fica como está.
pub(crate) fn add(
    paths: &WorkspacePaths,
    dir: &Path,
    session_id: SessionId,
    timestamp_ms: u64,
    label: Option<String>,
) -> Result<Bookmark, StorageError> {
    add_with_timeout(paths, dir, session_id, timestamp_ms, label, LOCK_TIMEOUT)
}

fn add_with_timeout(
    paths: &WorkspacePaths,
    dir: &Path,
    session_id: SessionId,
    timestamp_ms: u64,
    label: Option<String>,
    timeout: Duration,
) -> Result<Bookmark, StorageError> {
    let _guard = lock(paths, timeout)?;
    let files = SessionFiles::new(paths)?;
    // Sem isto, a escrita atômica recriaria a pasta de uma sessão apagada. Depois da trava, porque
    // a pasta pode sumir durante a espera.
    files.check_session_dir(dir)?;

    let mut bookmarks = read(&files, dir, session_id)?;
    let bookmark = Bookmark {
        id: Uuid::new_v4(),
        timestamp_ms,
        label: label
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty()),
        created_at: Utc::now(),
    };
    // Depois dos que têm o mesmo tempo: empates ficam na ordem de criação.
    let at = bookmarks.partition_point(|b| b.timestamp_ms <= timestamp_ms);
    bookmarks.insert(at, bookmark.clone());

    let bytes = serde_json::to_vec_pretty(&BookmarksFile {
        schema_version: BOOKMARKS_SCHEMA_VERSION,
        session_id,
        bookmarks,
    })?;
    // Acima do teto de leitura, o arquivo gravado nunca mais seria lido.
    if bytes.len() as u64 > MAX_SESSION_FILE_BYTES {
        return Err(std::io::Error::new(
            ErrorKind::FileTooLarge,
            format!("{BOOKMARKS_FILE} passaria do tamanho máximo; o marcador não foi gravado"),
        )
        .into());
    }
    atomic_write_bytes(&dir.join(BOOKMARKS_FILE), &bytes)?;
    Ok(bookmark)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::RuntimeMode;

    #[test]
    fn a_stuck_lock_holder_yields_an_error_instead_of_hanging() {
        let root = tempfile::tempdir().unwrap();
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().into());
        paths.ensure_dirs().unwrap();
        let dir = paths.recordings_dir.join("2026/12/sessao");
        fs::create_dir_all(&dir).unwrap();
        let id = Uuid::new_v4();
        let add = || add_with_timeout(&paths, &dir, id, 1, None, Duration::from_millis(50));

        let held = try_lock(&paths).unwrap().expect("trava livre");
        assert!(matches!(add(), Err(StorageError::Io(e)) if e.kind() == ErrorKind::TimedOut));
        assert!(!dir.join(BOOKMARKS_FILE).exists());

        drop(held);
        add().unwrap();
    }

    #[test]
    fn a_session_deleted_while_waiting_for_the_lock_is_not_recreated() {
        let root = tempfile::tempdir().unwrap();
        let paths = WorkspacePaths::from_root(RuntimeMode::Portable, root.path().into());
        paths.ensure_dirs().unwrap();
        let dir = paths.recordings_dir.join("2026/12/sessao");
        fs::create_dir_all(&dir).unwrap();

        let held = try_lock(&paths).unwrap().expect("trava livre");
        std::thread::scope(|s| {
            let waiting = s.spawn(|| add(&paths, &dir, Uuid::new_v4(), 1, None));
            // Tempo para a outra thread chegar à espera da trava.
            std::thread::sleep(Duration::from_millis(200));
            fs::remove_dir(&dir).unwrap();
            drop(held);
            assert!(matches!(
                waiting.join().unwrap(),
                Err(StorageError::InvalidPath(_))
            ));
        });
        assert!(!dir.exists());
    }
}
