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

pub const CORE_MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "sessions_transcripts_fts",
        sql: include_str!("../migrations/core_storage/0001_sessions_transcripts_fts.sql"),
    },
    Migration {
        version: 2,
        name: "router_pipeline_summaries",
        sql: include_str!("../migrations/core_storage/0002_router_pipeline_summaries.sql"),
    },
    Migration {
        version: 3,
        name: "export_artifact_hashes",
        sql: include_str!("../migrations/core_storage/0003_export_artifact_hashes.sql"),
    },
    Migration {
        version: 4,
        name: "transcript_segment_language",
        sql: include_str!("../migrations/core_storage/0004_transcript_segment_language.sql"),
    },
];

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
        // v1–v4: a v4 (T29) entra na contagem de migrações aplicadas.
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, CORE_MIGRATIONS).unwrap(),
            4
        );
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, CORE_MIGRATIONS).unwrap(),
            0
        );

        // A v3 (T14) acrescenta `export_artifact_hashes`: 7 tabelas da v1/v2 + 1 = 8. A v4 (T29)
        // só acrescenta uma coluna, então a contagem de tabelas continua 8.
        let tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('sessions','transcript_segments','sessions_fts','transcript_fts','router_jobs','pipeline_jobs','summaries','export_artifact_hashes')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 8);
    }

    #[test]
    fn v3_migration_applies_after_v2_preserving_data_and_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        // Banco "antigo": só v1 e v2, com uma fila de router já populada.
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, &CORE_MIGRATIONS[..2]).unwrap(),
            2
        );
        conn.execute(
            "INSERT INTO router_jobs (id, domain, idempotency_key, privacy_profile, payload_ref_json,
                status, next_attempt_at_ms, created_at_ms, updated_at_ms)
             VALUES ('j1', 'llm', 'k1', 'hybrid_with_local_fallback', '{}', 'pending', 0, 0, 0)",
            [],
        )
        .unwrap();

        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, &CORE_MIGRATIONS[..3]).unwrap(),
            1
        );
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, &CORE_MIGRATIONS[..3]).unwrap(),
            0
        );
        let jobs: i64 = conn
            .query_row("SELECT COUNT(*) FROM router_jobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(jobs, 1, "dados da v2 preservados na migração para a v3");
        let version: i64 = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE component = ?1 AND name = ?2",
                params![CORE_COMPONENT, "export_artifact_hashes"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 3);
    }

    #[test]
    fn v4_migration_adds_segment_language_preserving_v3_data_and_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        // Banco "antigo": v1–v3, com uma sessão e um segmento já transcritos (sem idioma).
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, &CORE_MIGRATIONS[..3]).unwrap(),
            3
        );
        conn.execute(
            "INSERT INTO sessions (id, slug, dir_path, title, started_at, capture_mode, audio_format,
                attendees_json, attendees_text, tags_json, tags_text, privacy_profile, status,
                metadata_updated_at, created_at, updated_at)
             VALUES ('s1', 'sess', '/p', 'T', '2026-01-01T00:00:00Z', 'MeetingDualTrack', 'flac', '[]', '', '[]', '',
                'HybridWithLocalFallback', 'completed', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO transcript_segments
                (session_id, seq, start_ms, end_ms, channel, speaker_label, text, is_final, provider, confidence)
             VALUES ('s1', 0, 1000, 2000, 'LocalMic', 'Você', 'reunião antiga', 1, 'apple_speech', 0.9)",
            [],
        )
        .unwrap();

        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, CORE_MIGRATIONS).unwrap(),
            1
        );
        // Rodar de novo não faz nada (o `ALTER TABLE` não roda duas vezes).
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, CORE_MIGRATIONS).unwrap(),
            0
        );

        // O segmento antigo continua lá, com `language` nulo; a busca FTS continua achando-o.
        let (text, language): (String, Option<String>) = conn
            .query_row(
                "SELECT text, language FROM transcript_segments WHERE session_id = 's1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(text, "reunião antiga");
        assert_eq!(language, None);
        let fts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM transcript_fts WHERE transcript_fts MATCH 'antiga'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts, 1, "índice FTS do segmento v3 preservado");

        // A coluna nova aceita a tag BCP-47.
        conn.execute(
            "INSERT INTO transcript_segments
                (session_id, seq, start_ms, end_ms, channel, speaker_label, text, is_final, provider, language)
             VALUES ('s1', 1, 3000, 4000, 'SystemAudio', 'Remoto', 'good morning', 1, 'echo', 'en-US')",
            [],
        )
        .unwrap();
        let language: Option<String> = conn
            .query_row(
                "SELECT language FROM transcript_segments WHERE seq = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(language.as_deref(), Some("en-US"));

        let version: i64 = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE component = ?1 AND name = ?2",
                params![CORE_COMPONENT, "transcript_segment_language"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 4);
    }

    #[test]
    fn v2_migration_applies_after_v1_and_is_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        // Aplica só a v1 e grava dados de sessão (o que existia no Marco 0).
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, &CORE_MIGRATIONS[..1]).unwrap(),
            1
        );
        conn.execute(
            "INSERT INTO sessions (id, slug, dir_path, title, started_at, capture_mode, audio_format,
                attendees_json, attendees_text, tags_json, tags_text, privacy_profile, status,
                metadata_updated_at, created_at, updated_at)
             VALUES ('s1', 'sess', '/p', 'T', '2026-01-01T00:00:00Z', 'MeetingDualTrack', 'flac', '[]', '', '[]', '',
                'HybridWithLocalFallback', 'completed', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();

        // Aplica a v2 em cima: dados da v1 não podem ser perdidos.
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, &CORE_MIGRATIONS[..2]).unwrap(),
            1
        );
        let preserved: i64 = conn
            .query_row("SELECT COUNT(*) FROM sessions WHERE id = 's1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            preserved, 1,
            "dados da v1 preservados na migração para a v2"
        );

        // Idempotente: rodar de novo (até a v2) não faz nada nem duplica linhas.
        assert_eq!(
            apply_component(&mut conn, CORE_COMPONENT, &CORE_MIGRATIONS[..2]).unwrap(),
            0
        );
        let version: i64 = conn
            .query_row(
                "SELECT version FROM schema_migrations WHERE component = ?1 AND name = ?2",
                params![CORE_COMPONENT, "router_pipeline_summaries"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, 2);
        let jobs: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pipeline_jobs WHERE job_kind = 'summarize_session'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(jobs, 0);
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
        // 4 migrações do `core_storage` (v1–v4; a v4 é da T29) + 1 do `mod_demo`.
        assert_eq!(rows, 5);
    }
}
