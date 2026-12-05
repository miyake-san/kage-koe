//! Migrações versionadas por componente em uma única tabela `schema_migrations`
//! (RFC 07 §1.2.2). Módulos externos registram as suas via [`crate::Database::apply_migrations`],
//! sempre através do ator escritor único.

use chrono::{SecondsFormat, Utc};
use rusqlite::{params, Connection};

use crate::StorageError;

/// Uma migração SQL imutável. Nunca edite uma migração já publicada: crie a próxima versão.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: i64,
    pub name: &'static str,
    pub sql: &'static str,
}

pub const CORE_COMPONENT: &str = "core_storage";

pub const CORE_MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "sessions_transcripts_fts",
    sql: include_str!("../migrations/core_storage/0001_sessions_transcripts_fts.sql"),
}];

const BOOTSTRAP_SQL: &str = "
CREATE TABLE IF NOT EXISTS schema_migrations (
    component   TEXT NOT NULL,
    version     INTEGER NOT NULL,
    name        TEXT NOT NULL,
    applied_at  TEXT NOT NULL,
    PRIMARY KEY (component, version)
);";

/// Aplica, em ordem e cada uma em sua própria transação, as migrações ainda não registradas.
/// Retorna quantas foram aplicadas agora (0 quando o banco já está atualizado).
pub fn apply_component(
    conn: &mut Connection,
    component: &str,
    migrations: &[Migration],
) -> Result<usize, StorageError> {
    conn.execute_batch(BOOTSTRAP_SQL)?;
    let current: i64 = conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations WHERE component = ?1",
        params![component],
        |row| row.get(0),
    )?;

    let mut pending: Vec<&Migration> = migrations.iter().filter(|m| m.version > current).collect();
    pending.sort_by_key(|m| m.version);

    for migration in &pending {
        let tx = conn.transaction()?;
        tx.execute_batch(migration.sql)?;
        tx.execute(
            "INSERT INTO schema_migrations (component, version, name, applied_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                component,
                migration.version,
                migration.name,
                Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
            ],
        )?;
        tx.commit()?;
    }
    Ok(pending.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_migrations_apply_once_and_are_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, CORE_MIGRATIONS).unwrap(),
            1
        );
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, CORE_MIGRATIONS).unwrap(),
            0
        );

        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('sessions','transcript_segments','sessions_fts','transcript_fts')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 4);
    }

    #[test]
    fn components_are_versioned_independently() {
        const MOD: &[Migration] = &[Migration {
            version: 1,
            name: "demo",
            sql: "CREATE TABLE demo_mod (id INTEGER PRIMARY KEY);",
        }];
        let mut conn = Connection::open_in_memory().unwrap();
        apply_component(&mut conn, CORE_COMPONENT, CORE_MIGRATIONS).unwrap();
        assert_eq!(apply_component(&mut conn, "mod_demo", MOD).unwrap(), 1);

        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2);
    }
}
