import type { Clock } from "../src/core/clock";
import type { Api, Listeners } from "../src/ipc/api";
import type { Segment, SessionDetail, SessionSummary } from "../src/ipc/types";

/** Um relógio que só anda quando o teste manda. */
export class FakeClock implements Clock {
  private time = 0;
  private timers: { at: number; run: () => void }[] = [];

  now = () => this.time;

  after(ms: number, run: () => void) {
    const timer = { at: this.time + ms, run };
    this.timers.push(timer);
    return () => {
      this.timers = this.timers.filter((t) => t !== timer);
    };
  }

  async advance(ms: number) {
    const end = this.time + ms;
    for (;;) {
      const next = this.timers.filter((t) => t.at <= end).sort((a, b) => a.at - b.at)[0];
      if (!next) break;
      this.timers = this.timers.filter((t) => t !== next);
      this.time = Math.max(this.time, next.at);
      next.run();
      await settle();
    }
    this.time = end;
  }
}

/** Deixa as promessas já resolvidas andarem. */
export async function settle() {
  for (let i = 0; i < 10; i += 1) await null;
}

interface Call {
  name: string;
  args: unknown[];
  resolve: (value: never) => void;
  reject: (error: unknown) => void;
}

/** Um Rust que só responde quando o teste manda. */
export class FakeApi implements Api {
  listeners: Listeners | null = null;
  pending: Call[] = [];
  /** Os comandos chamados, em ordem. */
  log: string[] = [];

  private call<T>(name: string, ...args: unknown[]): Promise<T> {
    this.log.push(name);
    return new Promise<T>((resolve, reject) => {
      this.pending.push({ name, args, resolve: resolve as Call["resolve"], reject });
    });
  }

  /** Os argumentos do pedido mais antigo ainda sem resposta. */
  args(name: string): unknown[] {
    return this.waiting(name).args;
  }

  count(name: string): number {
    return this.pending.filter((call) => call.name === name).length;
  }

  private waiting(name: string): Call {
    const call = this.pending.find((c) => c.name === name);
    if (!call) throw new Error(`nenhum ${name} esperando: ${this.pending.map((c) => c.name)}`);
    return call;
  }

  private take(name: string, newest: boolean): Call {
    const call = newest ? this.pending.findLast((c) => c.name === name) : this.waiting(name);
    if (!call) throw new Error(`nenhum ${name} esperando`);
    this.pending = this.pending.filter((c) => c !== call);
    return call;
  }

  async reply(name: string, value: unknown, newest = false) {
    this.take(name, newest).resolve(value as never);
    await settle();
  }

  async fail(name: string, error: unknown) {
    this.take(name, false).reject(error);
    await settle();
  }

  listen = async (listeners: Listeners) => {
    this.log.push("listen");
    this.listeners = listeners;
  };
  sessionState: Api["sessionState"] = () => this.call("state");
  permissions: Api["permissions"] = () => this.call("permissions");
  start: Api["start"] = (title) => this.call("start", title);
  stop: Api["stop"] = (id) => this.call("stop", id);
  bookmark: Api["bookmark"] = (id) => this.call("bookmark", id);
  list: Api["list"] = (limit, offset) => this.call("list", limit, offset);
  detail: Api["detail"] = (id) => this.call("detail", id);
  search: Api["search"] = (query) => this.call("search", query);
  saveNotes: Api["saveNotes"] = (id, markdown, sha) => this.call("save", id, markdown, sha);
  notesSettled: Api["notesSettled"] = () => this.call("settled");
  hideAll: Api["hideAll"] = () => this.call("hide");
  audioUrl = (path: string) => `asset://localhost/${encodeURIComponent(path)}`;
}

export function summary(id: string, more: Partial<SessionSummary> = {}): SessionSummary {
  return {
    session_id: id,
    title: `Sessão ${id}`,
    started_at: "2026-12-29T13:00:00Z",
    ended_at: "2026-12-29T13:30:00Z",
    duration_ms: 1_800_000,
    capture_mode: "MeetingDualTrack",
    status: "completed",
    dir_path: `/Users/ana/Meetings/${id}`,
    segment_count: 2,
    ...more,
  };
}

export function segment(start_ms: number, text: string, more: Partial<Segment> = {}): Segment {
  return {
    session_id: "a",
    start_ms,
    end_ms: start_ms + 1_000,
    channel: "LocalMic",
    speaker_id: null,
    text,
    is_final: true,
    provider: "teste",
    confidence: null,
    ...more,
  };
}

export function detail(
  id: string,
  notes: [markdown: string, sha256: string] | null = null,
  more: Partial<SessionDetail> = {},
): SessionDetail {
  return {
    metadata: {
      session_id: id,
      title: `Sessão ${id}`,
      started_at: "2026-12-29T13:00:00Z",
      ended_at: "2026-12-29T13:30:00Z",
      duration_ms: 1_800_000,
      capture_mode: "MeetingDualTrack",
      speakers: {},
      status: "completed",
    },
    segments: [segment(0, "bom dia"), segment(2_000, "vamos começar")],
    notes: notes && { markdown: notes[0], sha256: notes[1] },
    bookmarks: [],
    audio_path: `/Users/ana/Meetings/${id}/audio.flac`,
    warnings: [],
    ...more,
  };
}

export const CONFLICT = { code: "conflict", message: "o arquivo mudou" };
export const DISK_ERROR = { code: "storage", message: "falha de leitura ou escrita" };
