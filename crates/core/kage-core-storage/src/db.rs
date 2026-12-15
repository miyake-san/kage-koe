//! Acesso concorrente ao `_system/index.sqlite` (RFC 07 §1.2.3):
//! 1 ator escritor dedicado (`std::thread` + `mpsc`/`oneshot`) + pool de leitores somente-leitura.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OpenFlags};
use tokio::sync::{mpsc, oneshot};

use crate::migrations::{self, Migration};
use crate::StorageError;

type WriteJob = Box<dyn FnOnce(&mut Connection) + Send>;

const WRITER_PRAGMAS: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
PRAGMA temp_store = MEMORY;
PRAGMA cache_size = -16384;
PRAGMA wal_autocheckpoint = 1000;";

const READER_PRAGMAS: &str = "
PRAGMA busy_timeout = 5000;
PRAGMA temp_store = MEMORY;
PRAGMA cache_size = -16384;
PRAGMA query_only = ON;";

/// Handle clonável para o banco de índice. Todas as escritas do workspace passam por aqui.
#[derive(Clone)]
pub struct Database {
    writer: mpsc::Sender<WriteJob>,
    readers: Arc<ReaderPool>,
    path: PathBuf,
}

impl Database {
    /// Abre (criando se necessário) o banco, aplica PRAGMAs e as migrações do Core.
    pub fn open(path: &Path, reader_count: usize) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        conn.execute_batch(WRITER_PRAGMAS)?;
        migrations::apply_component(
            &mut conn,
            migrations::CORE_COMPONENT,
            migrations::CORE_MIGRATIONS,
        )?;

        let readers = Arc::new(ReaderPool::open(path, reader_count.max(1))?);

        let (tx, mut rx) = mpsc::channel::<WriteJob>(256);
        std::thread::Builder::new()
            .name("kage-sqlite-writer".into())
            .spawn(move || {
                while let Some(job) = rx.blocking_recv() {
                    // Um pânico dentro de um job não pode derrubar o escritor único do workspace;
                    // o chamador recebe erro porque o `oneshot` é descartado sem resposta.
                    let _ = catch_unwind(AssertUnwindSafe(|| job(&mut conn)));
                }
            })?;

        Ok(Self {
            writer: tx,
            readers,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Executa `f` no ator escritor (serializado com todas as outras escritas).
    pub async fn write<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StorageError> + Send + 'static,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.writer
            .send(Box::new(move |conn| {
                let _ = reply_tx.send(f(conn));
            }))
            .await
            .map_err(|_| StorageError::Database("ator escritor SQLite encerrado".into()))?;
        reply_rx
            .await
            .map_err(|_| StorageError::Database("job de escrita SQLite abortado (pânico)".into()))?
    }

    /// Executa `f` em uma conexão somente-leitura do pool (fora do runtime async).
    pub async fn read<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T, StorageError> + Send + 'static,
    {
        let readers = Arc::clone(&self.readers);
        tokio::task::spawn_blocking(move || readers.with_conn(f))
            .await
            .map_err(|e| StorageError::Database(format!("leitor SQLite abortado: {e}")))?
    }

    /// Versão **bloqueante** de [`Database::write`], para portas síncronas (como
    /// `ArtifactHashStore`) que não podem ser `async`.
    ///
    /// Use fora de um runtime tokio ou de dentro de `tokio::task::spawn_blocking`. Chamar direto
    /// de uma tarefa `async` entra em pânico (regra do `tokio::sync::mpsc::Sender::blocking_send`).
    pub fn write_blocking<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StorageError> + Send + 'static,
    {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        self.writer
            .blocking_send(Box::new(move |conn| {
                let _ = reply_tx.send(f(conn));
            }))
            .map_err(|_| StorageError::Database("ator escritor SQLite encerrado".into()))?;
        reply_rx
            .recv()
            .map_err(|_| StorageError::Database("job de escrita SQLite abortado (pânico)".into()))?
    }

    /// Versão **bloqueante** de [`Database::read`] (mesmas restrições de
    /// [`Database::write_blocking`]; aqui só bloqueia na conexão do pool, sem canal).
    pub fn read_blocking<T, F>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&Connection) -> Result<T, StorageError>,
    {
        self.readers.with_conn(f)
    }

    /// Registra as migrações de um componente externo (`mod_calendar`, `mod_voice_studio`...).
    pub async fn apply_migrations(
        &self,
        component: &'static str,
        migrations: &'static [Migration],
    ) -> Result<usize, StorageError> {
        self.write(move |conn| migrations::apply_component(conn, component, migrations))
            .await
    }
}

struct ReaderPool {
    conns: Vec<Mutex<Connection>>,
    next: AtomicUsize,
}

impl ReaderPool {
    fn open(path: &Path, count: usize) -> Result<Self, StorageError> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        let conns = (0..count)
            .map(|_| {
                let conn = Connection::open_with_flags(path, flags)?;
                conn.execute_batch(READER_PRAGMAS)?;
                Ok(Mutex::new(conn))
            })
            .collect::<Result<Vec<_>, StorageError>>()?;
        Ok(Self {
            conns,
            next: AtomicUsize::new(0),
        })
    }

    fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let start = self.next.fetch_add(1, Ordering::Relaxed);
        let n = self.conns.len();
        // Prefere uma conexão livre; se todas estiverem ocupadas, espera na escolhida pelo round-robin.
        for offset in 0..n {
            if let Ok(guard) = self.conns[(start + offset) % n].try_lock() {
                return f(&guard);
            }
        }
        let guard = self.conns[start % n]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&guard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writer_and_readers_share_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("_system/index.sqlite"), 2).unwrap();

        db.write(|c| {
            c.execute_batch("CREATE TABLE t (v INTEGER); INSERT INTO t VALUES (1), (2);")?;
            Ok(())
        })
        .await
        .unwrap();

        let sum: i64 = db
            .read(|c| Ok(c.query_row("SELECT SUM(v) FROM t", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(sum, 3);

        let journal: String = db
            .read(|c| Ok(c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?))
            .await
            .unwrap();
        assert_eq!(journal.to_lowercase(), "wal");
    }

    #[tokio::test]
    async fn readers_cannot_write() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("index.sqlite"), 1).unwrap();
        let result = db
            .read(|c| Ok(c.execute_batch("CREATE TABLE nope (x INTEGER);")?))
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn writer_survives_a_panicking_job() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("index.sqlite"), 1).unwrap();

        let failed: Result<(), _> = db.write(|_| panic!("job com bug")).await;
        assert!(failed.is_err());

        let ok = db
            .write(|c| Ok(c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))?))
            .await
            .unwrap();
        assert_eq!(ok, 1);
    }
}
