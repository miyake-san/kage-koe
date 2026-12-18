-- core_storage v1 — Marco 0: sessões, segmentos e índices FTS5 (RFC 07 §3.3, tabelas 2–5).
--
-- Desvio deliberado da RFC 07: `sessions_fts` NÃO tem a coluna `session_id`.
-- Em tabelas FTS5 de conteúdo externo, o SQLite lê cada coluna do índice pelo MESMO nome na
-- tabela de conteúdo; `sessions` usa `id`, então `session_id` quebraria `snippet()`/leituras.
-- O id da sessão é obtido por JOIN em `sessions.rowid`.

CREATE TABLE IF NOT EXISTS sessions (
    id                  TEXT PRIMARY KEY,
    slug                TEXT NOT NULL,
    dir_path            TEXT NOT NULL UNIQUE,
    title               TEXT NOT NULL DEFAULT '',
    started_at          TEXT NOT NULL,
    ended_at            TEXT,
    duration_ms         INTEGER NOT NULL DEFAULT 0,
    capture_mode        TEXT NOT NULL CHECK (capture_mode IN ('MeetingDualTrack', 'MicOnly')),
    audio_format        TEXT NOT NULL DEFAULT 'opus',
    audio_rel_path      TEXT,
    audio_sha256        TEXT,
    is_encrypted        INTEGER NOT NULL DEFAULT 0,
    encryption_scheme   TEXT,
    calendar_event_id   TEXT,
    attendees_json      TEXT NOT NULL DEFAULT '[]',
    attendees_text      TEXT NOT NULL DEFAULT '',
    tags_json           TEXT NOT NULL DEFAULT '[]',
    tags_text           TEXT NOT NULL DEFAULT '',
    language_hint       TEXT,
    privacy_profile     TEXT NOT NULL DEFAULT 'HybridWithLocalFallback',
    status              TEXT NOT NULL CHECK (status IN ('recording', 'completed', 'recovered', 'failed')),
    notes_md            TEXT NOT NULL DEFAULT '',
    notes_sha256        TEXT,
    summary_md          TEXT NOT NULL DEFAULT '',
    summary_sha256      TEXT,
    transcript_text     TEXT NOT NULL DEFAULT '',
    metadata_updated_at TEXT NOT NULL,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_started_at ON sessions(started_at DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_status ON sessions(status);
CREATE INDEX IF NOT EXISTS idx_sessions_calendar_event ON sessions(calendar_event_id);

CREATE TABLE IF NOT EXISTS transcript_segments (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    start_ms        INTEGER NOT NULL,
    end_ms          INTEGER NOT NULL,
    channel         TEXT NOT NULL CHECK (channel IN ('LocalMic', 'SystemAudio', 'Mixed')),
    speaker_id      TEXT,
    speaker_label   TEXT NOT NULL DEFAULT '',
    text            TEXT NOT NULL,
    is_final        INTEGER NOT NULL DEFAULT 1,
    provider        TEXT NOT NULL,
    confidence      REAL,
    UNIQUE(session_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_segments_session_time ON transcript_segments(session_id, start_ms);

CREATE VIRTUAL TABLE IF NOT EXISTS sessions_fts USING fts5(
    title,
    notes_md,
    summary_md,
    transcript_text,
    attendees_text,
    tags_text,
    content='sessions',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_insert AFTER INSERT ON sessions BEGIN
    INSERT INTO sessions_fts(rowid, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES (new.rowid, new.title, new.notes_md, new.summary_md, new.transcript_text, new.attendees_text, new.tags_text);
END;

CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_delete AFTER DELETE ON sessions BEGIN
    INSERT INTO sessions_fts(sessions_fts, rowid, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES ('delete', old.rowid, old.title, old.notes_md, old.summary_md, old.transcript_text, old.attendees_text, old.tags_text);
END;

-- Só reindexa quando colunas pesquisáveis mudam (evita reescrever o índice a cada `updated_at`).
CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_update
AFTER UPDATE OF title, notes_md, summary_md, transcript_text, attendees_text, tags_text ON sessions BEGIN
    INSERT INTO sessions_fts(sessions_fts, rowid, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES ('delete', old.rowid, old.title, old.notes_md, old.summary_md, old.transcript_text, old.attendees_text, old.tags_text);
    INSERT INTO sessions_fts(rowid, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES (new.rowid, new.title, new.notes_md, new.summary_md, new.transcript_text, new.attendees_text, new.tags_text);
END;

CREATE VIRTUAL TABLE IF NOT EXISTS transcript_fts USING fts5(
    session_id UNINDEXED,
    start_ms UNINDEXED,
    speaker_label,
    text,
    content='transcript_segments',
    content_rowid='id',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS trg_transcript_fts_insert AFTER INSERT ON transcript_segments BEGIN
    INSERT INTO transcript_fts(rowid, session_id, start_ms, speaker_label, text)
    VALUES (new.id, new.session_id, new.start_ms, new.speaker_label, new.text);
END;

CREATE TRIGGER IF NOT EXISTS trg_transcript_fts_delete AFTER DELETE ON transcript_segments BEGIN
    INSERT INTO transcript_fts(transcript_fts, rowid, session_id, start_ms, speaker_label, text)
    VALUES ('delete', old.id, old.session_id, old.start_ms, old.speaker_label, old.text);
END;

CREATE TRIGGER IF NOT EXISTS trg_transcript_fts_update AFTER UPDATE ON transcript_segments BEGIN
    INSERT INTO transcript_fts(transcript_fts, rowid, session_id, start_ms, speaker_label, text)
    VALUES ('delete', old.id, old.session_id, old.start_ms, old.speaker_label, old.text);
    INSERT INTO transcript_fts(rowid, session_id, start_ms, speaker_label, text)
    VALUES (new.id, new.session_id, new.start_ms, new.speaker_label, new.text);
END;
