-- core_storage v3: memória de exportação incremental (RFC 07 §3.3, RFC 04 §3.4.3, RFC 08 §4.4).
--
-- `export_artifact_hashes` guarda, por (job, sessão, tipo de artefato, destino), o SHA-256 do
-- último conteúdo exportado com sucesso. É a persistência de `kage_core_bus::ArtifactHashStore`
-- (implementada por `SqliteArtifactHashStore`).
--
-- Desvio do DDL da RFC 07 §3.3: `job_id` NÃO referencia `export_jobs(id)`. A tabela `export_jobs`
-- ainda não existe (vem com o motor do scheduler/workflows, onda 3) e `job_id` também aceita um
-- `workflow_id` da RFC 08. Quando `export_jobs`/`workflows` existirem, a integridade por job será
-- reforçada pela camada que os cria (nova migração), sem reescrever esta.

CREATE TABLE IF NOT EXISTS export_artifact_hashes (
    job_id                  TEXT NOT NULL,
    session_id              TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    artifact_kind           TEXT NOT NULL,
    destination_fingerprint TEXT NOT NULL,
    content_sha256          TEXT NOT NULL,
    remote_location         TEXT NOT NULL,
    bytes_written           INTEGER NOT NULL,
    exported_at             TEXT NOT NULL,
    PRIMARY KEY (job_id, session_id, artifact_kind, destination_fingerprint)
);

CREATE INDEX IF NOT EXISTS idx_export_artifact_hashes_session
    ON export_artifact_hashes(session_id);
