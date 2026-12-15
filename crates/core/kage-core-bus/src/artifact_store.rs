//! Porta da memória de "o que já foi exportado para onde" (RFC 04 §3.4.3; tabela
//! `export_artifact_hashes` da RFC 07 §3.3).
//!
//! A trait mora no Core (decisão do mantenedor, 2026-12-15) para que `kage-core-storage` possa
//! implementá-la em SQLite sem depender de `kage-mod-scheduler` (anel externo). O agendador só
//! consome a porta; a versão em memória (testes) continua no módulo e a versão durável
//! (`SqliteArtifactHashStore`) fica no storage. O chamador injeta a implementação escolhida.
//!
//! A trait é **síncrona** e sem I/O assíncrono na assinatura, como a lógica do agendador.

use chrono::{DateTime, Utc};
use thiserror::Error;

/// Chave composta `(job_id, session_id, artifact_kind, destination_fingerprint)`.
///
/// `job_id` é texto para servir tanto ao `ScheduledExportJob` (UUID) quanto a um `workflow_id`
/// da RFC 08.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArtifactKey {
    pub job_id: String,
    pub session_id: String,
    pub artifact_kind: String,
    pub destination_fingerprint: String,
}

/// O que foi gravado no destino na última exportação bem-sucedida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactRecord {
    pub content_sha256: String,
    pub remote_location: String,
    pub bytes_written: u64,
    pub exported_at: DateTime<Utc>,
}

/// Falha ao ler ou gravar a memória de artefatos exportados.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ArtifactStoreError {
    /// Falha do armazenamento subjacente (SQLite, E/S, dado corrompido).
    #[error("falha no armazenamento de hashes de artefatos: {0}")]
    Backend(String),
}

/// Armazém dos hashes exportados.
pub trait ArtifactHashStore: Send + Sync {
    fn get(&self, key: &ArtifactKey) -> Result<Option<ArtifactRecord>, ArtifactStoreError>;
    /// `UPSERT`: substitui o registro anterior da mesma chave.
    fn upsert(&self, key: ArtifactKey, record: ArtifactRecord) -> Result<(), ArtifactStoreError>;
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use chrono::TimeZone;

    use super::*;

    /// Armazém mínimo só para provar que a trait é implementável e usável como `dyn`.
    #[derive(Default)]
    struct Mapa(Mutex<HashMap<ArtifactKey, ArtifactRecord>>);

    impl ArtifactHashStore for Mapa {
        fn get(&self, key: &ArtifactKey) -> Result<Option<ArtifactRecord>, ArtifactStoreError> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn upsert(
            &self,
            key: ArtifactKey,
            record: ArtifactRecord,
        ) -> Result<(), ArtifactStoreError> {
            self.0.lock().unwrap().insert(key, record);
            Ok(())
        }
    }

    #[test]
    fn trait_e_usavel_como_objeto_dinamico() {
        let store: Box<dyn ArtifactHashStore> = Box::new(Mapa::default());
        let key = ArtifactKey {
            job_id: "j".into(),
            session_id: "s".into(),
            artifact_kind: "summary_md".into(),
            destination_fingerprint: "d".into(),
        };
        let record = ArtifactRecord {
            content_sha256: "abc".into(),
            remote_location: "x.md".into(),
            bytes_written: 3,
            exported_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        };
        assert_eq!(store.get(&key).unwrap(), None);
        store.upsert(key.clone(), record.clone()).unwrap();
        assert_eq!(store.get(&key).unwrap(), Some(record));
    }

    #[test]
    fn erro_do_backend_carrega_a_mensagem() {
        let erro = ArtifactStoreError::Backend("disco cheio".into());
        assert!(erro.to_string().contains("disco cheio"));
    }
}
