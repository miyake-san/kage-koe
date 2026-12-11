-- core_storage v2 — Marco 0 / Marco 2 fatia 1: filas duráveis e resumos (RFC 07 §3.3).
--
-- Tabelas novas (component core_storage, versão 2):
--  - router_jobs: fila durável do Model Router (stt/llm/tts).
--    Implementação SQLite (`SqliteRouterJobQueue`) fica para a onda 2 (T05 define o
--    trait `DurableJobQueue` em `kage-core-router`; aqui só as colunas são criadas).
--  - pipeline_jobs: fila outbox pós-sessão (summarize_session, etc.), de `kage-core-storage`.
--  - summaries: histórico de resumos por sessão, de `kage-core-storage`.

-- 9. Fila durável do Model Router (kage-core-router::DurableJobQueue).
CREATE TABLE IF NOT EXISTS router_jobs (
    id                  TEXT PRIMARY KEY,            -- UUID v4
    domain              TEXT NOT NULL CHECK (domain IN ('stt', 'llm', 'tts')),
    session_id          TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    idempotency_key     TEXT NOT NULL UNIQUE,
    privacy_profile     TEXT NOT NULL CHECK (privacy_profile IN ('air_gapped_local_only', 'hybrid_with_local_fallback')),
    payload_ref_json    TEXT NOT NULL,               -- Ponteiro leve p/ arquivo em disco + offsets (zero BLOB PCM)
    status              TEXT NOT NULL CHECK (status IN ('pending', 'in_progress', 'retry_scheduled', 'completed', 'dead_letter')),
    attempts            INTEGER NOT NULL DEFAULT 0,
    max_attempts        INTEGER NOT NULL DEFAULT 12,
    next_attempt_at_ms  INTEGER NOT NULL,
    lease_until_ms      INTEGER,
    last_error_kind     TEXT,
    last_error_msg      TEXT,
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_router_jobs_due
    ON router_jobs(domain, status, next_attempt_at_ms)
    WHERE status IN ('pending', 'retry_scheduled');

CREATE INDEX IF NOT EXISTS idx_router_jobs_lease
    ON router_jobs(status, lease_until_ms)
    WHERE status = 'in_progress';

-- 10. Fila outbox de pós-processamento (reconciliada da RFC 04 durable_jobs).
CREATE TABLE IF NOT EXISTS pipeline_jobs (
    id                  TEXT PRIMARY KEY,            -- UUID v4
    job_kind            TEXT NOT NULL CHECK (job_kind IN ('stt_reprocess', 'diarize_session', 'embed_session', 'summarize_session', 'convert_artifact')),
    session_id          TEXT REFERENCES sessions(id) ON DELETE CASCADE,
    dedupe_key          TEXT UNIQUE,
    payload_json        TEXT NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('pending', 'running', 'succeeded', 'failed_retryable', 'dead_letter')),
    priority            INTEGER NOT NULL DEFAULT 100,
    attempts            INTEGER NOT NULL DEFAULT 0,
    max_attempts        INTEGER NOT NULL DEFAULT 5,
    next_attempt_at_ms  INTEGER NOT NULL,
    locked_by           TEXT,
    locked_until_ms     INTEGER,
    last_error          TEXT,
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_pipeline_jobs_poll
    ON pipeline_jobs(status, next_attempt_at_ms, priority);

-- 11. Histórico de resumos (kage-mod-summarizer).
CREATE TABLE IF NOT EXISTS summaries (
    id              TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    template_id     TEXT NOT NULL,
    output_language TEXT NOT NULL,
    provider_used   TEXT NOT NULL,
    privacy_profile TEXT NOT NULL,
    source_hash     TEXT NOT NULL,
    file_rel_path   TEXT NOT NULL,
    is_active       INTEGER NOT NULL DEFAULT 1,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_summaries_session ON summaries(session_id, created_at DESC);
