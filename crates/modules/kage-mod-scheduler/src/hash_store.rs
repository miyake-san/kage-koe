//! Memória de "o que já foi exportado para onde" (RFC 04 §3.4.3, tabela `export_artifact_hashes`
//! da RFC 07 §3.3).
//!
//! A trait é síncrona e sem SQLite e vive em `kage-core-bus` (decisão do mantenedor, 2026-12-15):
//! assim o `kage-core-storage` implementa a versão SQLite (`SqliteArtifactHashStore`) sem depender
//! deste módulo, e o chamador injeta a implementação. Aqui ficam os reexports, para manter os
//! caminhos `kage_mod_scheduler::ArtifactHashStore` etc., e a versão em memória.

use std::collections::HashMap;
use std::sync::Mutex;

pub use kage_core_bus::{ArtifactHashStore, ArtifactKey, ArtifactRecord, ArtifactStoreError};

/// Implementação em memória (testes e execuções sem persistência).
#[derive(Debug, Default)]
pub struct InMemoryArtifactHashStore {
    records: Mutex<HashMap<ArtifactKey, ArtifactRecord>>,
}

impl InMemoryArtifactHashStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Quantidade de registros (útil em testes).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ArtifactKey, ArtifactRecord>> {
        // O mapa nunca fica num estado intermediário inválido; um envenenamento é ignorável.
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl ArtifactHashStore for InMemoryArtifactHashStore {
    fn get(&self, key: &ArtifactKey) -> Result<Option<ArtifactRecord>, ArtifactStoreError> {
        Ok(self.lock().get(key).cloned())
    }

    fn upsert(&self, key: ArtifactKey, record: ArtifactRecord) -> Result<(), ArtifactStoreError> {
        self.lock().insert(key, record);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;

    fn chave(sessao: &str) -> ArtifactKey {
        ArtifactKey {
            job_id: "job-1".into(),
            session_id: sessao.into(),
            artifact_kind: "summary_md".into(),
            destination_fingerprint: "dest-a".into(),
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
        let store = InMemoryArtifactHashStore::new();
        assert!(store.is_empty());
        assert_eq!(store.get(&chave("s1")).unwrap(), None);

        store.upsert(chave("s1"), registro("aaa")).unwrap();
        store.upsert(chave("s1"), registro("bbb")).unwrap();
        store.upsert(chave("s2"), registro("ccc")).unwrap();

        assert_eq!(store.len(), 2);
        assert_eq!(
            store.get(&chave("s1")).unwrap().unwrap().content_sha256,
            "bbb"
        );
    }
}
