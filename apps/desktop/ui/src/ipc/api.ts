import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type {
  Bookmark,
  CoreEvent,
  Permissions,
  SearchHit,
  SessionDetail,
  SessionId,
  SessionState,
  SessionSummary,
  StoppedSession,
} from "./types";

export interface Listeners {
  coreEvent(event: CoreEvent): void;
  sessionState(state: SessionState): void;
  eventsLost(): void;
  /** O app vai sair. */
  closing(): void;
}

/** Tudo o que a interface pede ao Rust. Injetado, para os testes usarem um falso. */
export interface Api {
  listen(listeners: Listeners): Promise<void>;
  sessionState(): Promise<SessionState>;
  permissions(): Promise<Permissions>;
  start(title: string | null): Promise<SessionId>;
  stop(id: SessionId): Promise<StoppedSession>;
  bookmark(id: SessionId): Promise<Bookmark>;
  list(limit: number, offset: number): Promise<SessionSummary[]>;
  detail(id: SessionId): Promise<SessionDetail>;
  search(query: string): Promise<SearchHit[]>;
  /** `expectedSha` vazio = não havia notas. Devolve o SHA novo. */
  saveNotes(id: SessionId, markdown: string, expectedSha: string): Promise<string>;
  /** A resposta a `closing`: o app não precisa mais esperar as notas. */
  notesSettled(): Promise<void>;
  hideAll(): Promise<void>;
  audioUrl(path: string): string;
}

export const tauriApi: Api = {
  async listen(on) {
    await Promise.all([
      listen<CoreEvent>("kage://core-event", (e) => on.coreEvent(e.payload)),
      listen<SessionState>("kage://session-state", (e) => on.sessionState(e.payload)),
      listen("kage://core-events-lost", () => on.eventsLost()),
      listen("kage://closing", () => on.closing()),
    ]);
  },
  sessionState: () => invoke("get_session_state"),
  permissions: () => invoke("get_runtime_permissions_status"),
  start: (title) => invoke("start_recording", { title }),
  stop: (session_id) => invoke("stop_recording", { session_id }),
  bookmark: (session_id) => invoke("add_session_bookmark", { session_id }),
  list: (limit, offset) => invoke("list_sessions", { limit, offset }),
  detail: (session_id) => invoke("get_session_detail", { session_id }),
  search: (query) => invoke("search_sessions", { query, limit: 50 }),
  saveNotes: (session_id, markdown, expected_sha256) =>
    invoke("save_manual_notes", { session_id, markdown, expected_sha256 }),
  notesSettled: () => invoke("notes_settled"),
  hideAll: () => invoke("panic_hide"),
  audioUrl: (path) => convertFileSrc(path),
};
