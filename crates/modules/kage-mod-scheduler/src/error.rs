//! Erros tipados do agendador.

use std::path::PathBuf;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("expressão cron inválida: {0}")]
    InvalidCron(String),
    #[error("fuso horário IANA desconhecido: {0}")]
    InvalidTimezone(String),
    #[error("padrão de nomes inválido: {0}")]
    InvalidNamingPattern(String),
    #[error("a expressão cron não tem próxima ocorrência: {0}")]
    NoNextOccurrence(String),
    /// Outra instância (GUI ou `kage run-scheduled-exports`) já mantém o lock do agendador.
    /// O chamador headless deve encerrar limpo com código 0 (RFC 04 §3.4.1).
    #[error("o agendador já está em execução em outra instância (lock: {})", .0.display())]
    AlreadyRunning(PathBuf),
    #[error("falha ao exportar para destino: {0}")]
    Destination(String),
    #[error("falha no armazenamento de hashes de artefatos: {0}")]
    HashStore(String),
    #[error("erro de E/S em {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl From<kage_core_bus::ArtifactStoreError> for SchedulerError {
    fn from(err: kage_core_bus::ArtifactStoreError) -> Self {
        match err {
            kage_core_bus::ArtifactStoreError::Backend(msg) => Self::HashStore(msg),
        }
    }
}

impl SchedulerError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
