//! `SqliteArtifactHashStore`: persistência de `kage_core_bus::ArtifactHashStore` na tabela
//! `export_artifact_hashes` (migração `core_storage` v3; RFC 07 §3.3, RFC 04 §3.4.3).
//!
//! A porta é **síncrona** (o agendador é lógica síncrona). Por isso esta implementação usa
//! [`Database::write_blocking`]/[`Database::read_blocking`]: sem runtime ou em `spawn_blocking`
//! funciona; numa tarefa `async` de runtime multi-thread usa `block_in_place`; num runtime
//! `current_thread` devolve erro (use `spawn_blocking`). Nunca a chame de dentro de um closure
//! de `Database::write` (deadlock).
//! O agendador não conhece esta crate; quem monta o motor injeta o armazém.

use chrono::{DateTime, SecondsFormat, Utc};
use kage_core_bus::{ArtifactHashStore, ArtifactKey, ArtifactRecord, ArtifactStoreError};
use rusqlite::{params, OptionalExtension};

use crate::{Database, StorageError};

/// Memória de exportação incremental sobre o ator escritor único de [`Database`].
#[derive(Clone)]
pub struct SqliteArtifactHashStore {
    db: Database,
}

impl SqliteArtifactHashStore {
    pub fn new(db: Database) -> Self {
        Self { db }
    }
}

fn backend(err: StorageError) -> ArtifactStoreError {
    ArtifactStoreError::Backend(err.to_string())
}

impl ArtifactHashStore for SqliteArtifactHashStore {
    fn get(&self, key: &ArtifactKey) -> Result<Option<ArtifactRecord>, ArtifactStoreError> {
        let key = key.clone();
        self.db
            .read_blocking(move |c| {
                let row = c
                    .query_row(
                        "SELECT content_sha256, remote_location, bytes_written, exported_at
                         FROM export_artifact_hashes
                         WHERE job_id = ?1 AND session_id = ?2
                           AND artifact_kind = ?3 AND destination_fingerprint = ?4",
                        params![
                            key.job_id,
                            key.session_id,
                            key.artifact_kind,
                            key.destination_fingerprint
                        ],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                                r.get::<_, String>(3)?,
                            ))
                        },
                    )
                    .optional()?;
                row.map(|(content_sha256, remote_location, bytes, exported_at)| {
                    Ok(ArtifactRecord {
                        content_sha256,
                        remote_location,
                        bytes_written: u64::try_from(bytes).map_err(|_| {
                            StorageError::Database(format!("bytes_written negativo: {bytes}"))
                        })?,
                        exported_at: DateTime::parse_from_rfc3339(&exported_at)
                            .map_err(|e| {
                                StorageError::Database(format!(
                                    "exported_at inválido ({exported_at}): {e}"
                                ))
                            })?
                            .with_timezone(&Utc),
                    })
                })
                .transpose()
            })
            .map_err(backend)
    }

    fn upsert(&self, key: ArtifactKey, record: ArtifactRecord) -> Result<(), ArtifactStoreError> {
        let bytes = i64::try_from(record.bytes_written).map_err(|_| {
            ArtifactStoreError::Backend(format!(
                "bytes_written acima do limite do SQLite: {}",
                record.bytes_written
            ))
        })?;
        // `AutoSi` preserva toda a precisão do instante: o `get` devolve exatamente o que entrou.
        let exported_at = record
            .exported_at
            .to_rfc3339_opts(SecondsFormat::AutoSi, true);
        self.db
            .write_blocking(move |c| {
                c.execute(
                    "INSERT INTO export_artifact_hashes (
                        job_id, session_id, artifact_kind, destination_fingerprint,
                        content_sha256, remote_location, bytes_written, exported_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(job_id, session_id, artifact_kind, destination_fingerprint)
                     DO UPDATE SET
                        content_sha256  = excluded.content_sha256,
                        remote_location = excluded.remote_location,
                        bytes_written   = excluded.bytes_written,
                        exported_at     = excluded.exported_at",
                    params![
                        key.job_id,
                        key.session_id,
                        key.artifact_kind,
                        key.destination_fingerprint,
                        record.content_sha256,
                        record.remote_location,
                        bytes,
                        exported_at
                    ],
                )?;
                Ok(())
            })
            .map_err(backend)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use chrono::TimeZone;

    use super::*;

    fn abrir(root: &Path) -> Database {
        Database::open(&root.join("_system/index.sqlite"), 1).unwrap()
    }

    /// `export_artifact_hashes.session_id` referencia `sessions(id)`: cria a sessão mínima.
    fn inserir_sessao(db: &Database, id: &str) {
        let id = id.to_string();
        db.write_blocking(move |c| {
            c.execute(
                "INSERT INTO sessions (id, slug, dir_path, title, started_at, capture_mode, audio_format,
                    attendees_json, attendees_text, tags_json, tags_text, privacy_profile, status,
                    metadata_updated_at, created_at, updated_at)
                 VALUES (?1, 'sess', ?2, 'T', '2026-01-01T00:00:00Z', 'MeetingDualTrack', 'flac', '[]', '', '[]', '',
                    'HybridWithLocalFallback', 'completed', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                params![id, format!("/{id}")],
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn chave(sessao: &str, destino: &str) -> ArtifactKey {
        ArtifactKey {
            job_id: "job-1".into(),
            session_id: sessao.into(),
            artifact_kind: "summary_md".into(),
            destination_fingerprint: destino.into(),
        }
    }

    fn registro(hash: &str) -> ArtifactRecord {
        ArtifactRecord {
            content_sha256: hash.into(),
            remote_location: "x/y.md".into(),
            bytes_written: 3,
            exported_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        }
    }

    #[test]
    fn upsert_substitui_e_get_le() {
        let root = tempfile::tempdir().unwrap();
        let db = abrir(root.path());
        inserir_sessao(&db, "s1");
        inserir_sessao(&db, "s2");
        let store = SqliteArtifactHashStore::new(db);

        assert_eq!(store.get(&chave("s1", "d")).unwrap(), None);

        store.upsert(chave("s1", "d"), registro("aaa")).unwrap();
        store.upsert(chave("s1", "d"), registro("bbb")).unwrap();
        store.upsert(chave("s2", "d"), registro("ccc")).unwrap();
        store.upsert(chave("s1", "outro"), registro("ddd")).unwrap();

        assert_eq!(
            store
                .get(&chave("s1", "d"))
                .unwrap()
                .unwrap()
                .content_sha256,
            "bbb",
            "o upsert substitui o registro da mesma chave"
        );
        assert_eq!(
            store
                .get(&chave("s2", "d"))
                .unwrap()
                .unwrap()
                .content_sha256,
            "ccc"
        );
        assert_eq!(
            store
                .get(&chave("s1", "outro"))
                .unwrap()
                .unwrap()
                .content_sha256,
            "ddd",
            "destinos diferentes não compartilham histórico"
        );
    }

    #[test]
    fn sobrevive_a_fechar_e_reabrir_o_banco_sem_perder_precisao() {
        let root = tempfile::tempdir().unwrap();
        let instante = Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap()
            + chrono::Duration::nanoseconds(123_456_789);
        let esperado = ArtifactRecord {
            content_sha256: "abc123".into(),
            remote_location: "pasta/resumo.md".into(),
            bytes_written: u64::from(u32::MAX) + 1,
            exported_at: instante,
        };
        {
            let db = abrir(root.path());
            inserir_sessao(&db, "s1");
            SqliteArtifactHashStore::new(db)
                .upsert(chave("s1", "d"), esperado.clone())
                .unwrap();
        }
        let reaberto = SqliteArtifactHashStore::new(abrir(root.path()));
        assert_eq!(reaberto.get(&chave("s1", "d")).unwrap(), Some(esperado));
    }

    #[test]
    fn sessao_inexistente_vira_erro_do_backend_sem_panico() {
        let root = tempfile::tempdir().unwrap();
        let store = SqliteArtifactHashStore::new(abrir(root.path()));
        let erro = store
            .upsert(chave("sessao-que-nao-existe", "d"), registro("x"))
            .unwrap_err();
        assert!(matches!(erro, ArtifactStoreError::Backend(_)));
    }

    #[test]
    fn apagar_a_sessao_remove_os_hashes_em_cascata() {
        let root = tempfile::tempdir().unwrap();
        let db = abrir(root.path());
        inserir_sessao(&db, "s1");
        let store = SqliteArtifactHashStore::new(db.clone());
        store.upsert(chave("s1", "d"), registro("aaa")).unwrap();

        db.write_blocking(|c| {
            c.execute("DELETE FROM sessions WHERE id = 's1'", [])?;
            Ok(())
        })
        .unwrap();
        assert_eq!(store.get(&chave("s1", "d")).unwrap(), None);
    }

    #[test]
    fn funciona_atras_do_scheduler_via_trait_object() {
        // Prova de que a porta do bus é a que o storage implementa (o scheduler só vê o `dyn`).
        let root = tempfile::tempdir().unwrap();
        let db = abrir(root.path());
        inserir_sessao(&db, "s1");
        let store: Box<dyn ArtifactHashStore> = Box::new(SqliteArtifactHashStore::new(db));
        store.upsert(chave("s1", "d"), registro("aaa")).unwrap();
        assert!(store.get(&chave("s1", "d")).unwrap().is_some());
    }
}
