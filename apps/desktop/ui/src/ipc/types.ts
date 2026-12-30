// O que o Rust serializa (`serde`), campo a campo. Os campos que a interface não usa ficam de fora.

export type SessionId = string;

/** `kage_core_bus::AudioChannelSource` */
export type Channel = "LocalMic" | "SystemAudio" | "Mixed";

/** `kage_core_storage::SessionStatus` */
export type SessionStatus = "recording" | "completed" | "recovered" | "failed";

/** `kage_core_bus::TranscriptSegment` */
export interface Segment {
  session_id: SessionId;
  start_ms: number;
  end_ms: number;
  channel: Channel;
  speaker_id: string | null;
  text: string;
  is_final: boolean;
  provider: string;
  confidence: number | null;
  /** Ausente quando ninguém sabe. */
  language?: string;
}

/** `kage_core_storage::Bookmark` */
export interface Bookmark {
  id: string;
  timestamp_ms: number;
  label: string | null;
  created_at: string;
}

/** `kage_core_storage::SessionSummary` */
export interface SessionSummary {
  session_id: SessionId;
  title: string;
  started_at: string;
  ended_at: string | null;
  duration_ms: number;
  capture_mode: string;
  status: SessionStatus;
  dir_path: string;
  segment_count: number;
}

/** `kage_core_storage::SearchHit`. `snippet` marca cada termo achado entre `[` e `]`. */
export interface SearchHit {
  session_id: SessionId;
  title: string;
  started_at: string;
  dir_path: string;
  score: number;
  snippet: string;
  matched_start_ms: number | null;
}

/** `kage_core_storage::SessionNotes` */
export interface SessionNotes {
  markdown: string;
  sha256: string;
}

/** `kage_core_storage::DetailWarning` */
export interface DetailWarning {
  /** Nome do arquivo na pasta da sessão, ou `audio`. */
  file: string;
  message: string;
}

/** `kage_core_storage::SessionDetail` */
export interface SessionDetail {
  metadata: {
    session_id: SessionId;
    title: string;
    started_at: string;
    ended_at: string | null;
    duration_ms: number;
    capture_mode: string;
    speakers: Record<string, string>;
    status: SessionStatus;
  };
  segments: Segment[];
  /** `null` também quando o arquivo existe e não pôde ser lido: aí há um aviso de `notes.md`. */
  notes: SessionNotes | null;
  bookmarks: Bookmark[];
  /** O único caminho que serve para abrir o áudio. */
  audio_path: string | null;
  warnings: DetailWarning[];
}

/** `session_actor::SessionState` */
export type SessionState =
  | { phase: "idle" }
  | { phase: "starting"; session_id: SessionId }
  | { phase: "recording"; session_id: SessionId; started_at: string; transcribing: boolean }
  | { phase: "stopping"; session_id: SessionId };

/** `sessions::StoppedSession` */
export interface StoppedSession {
  session_id: SessionId;
  status: SessionStatus;
  ended_at: string;
  segment_count: number;
  warnings: string[];
}

export type Permission =
  | "not_determined"
  | "denied"
  | "restricted"
  | "authorized"
  | "not_queryable";

/** `permissions::Permissions` */
export interface Permissions {
  microphone: Permission;
  speech_recognition: Permission;
  system_audio: Permission;
}

/** Os `kage_core_bus::CoreEvent` que a janela usa. */
export type KnownCoreEvent =
  | { type: "transcript_segment_ready"; segment: Segment }
  | { type: "transcript_partial"; session_id: SessionId; channel: Channel; text: string }
  | { type: "bookmark_added"; session_id: SessionId; timestamp_ms: number; label: string | null }
  | { type: "session_warning"; session_id: SessionId; message: string }
  | { type: "audio_silence_warning"; session_id: SessionId; channel: Channel; message: string }
  | { type: "audio_analysis_disabled"; session_id: SessionId; reason: string }
  | { type: "session_failed"; session_id: SessionId; reason: string }
  | { type: "session_completed"; session_id: SessionId };

/** Os outros chegam também e são ignorados. */
export type CoreEvent = KnownCoreEvent | { type: "other" };

/** `error::ErrorCode` */
export const ERROR_CODES = [
  "not_ready",
  "unavailable",
  "closing",
  "busy",
  "not_active",
  "still_starting",
  "canceled",
  "start_failed",
  "finalize_failed",
  "bookmark_failed",
  "unsupported",
  "invalid_input",
  "not_found",
  "conflict",
  "corrupted_file",
  "storage",
] as const;
export type ErrorCode = (typeof ERROR_CODES)[number];
