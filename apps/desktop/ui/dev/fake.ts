// Um Rust de mentira, com dados inventados, para ver a interface num navegador. Nunca entra no build
// do app: um teste em `config_tests.rs` procura esta marca nele.
export const MARK = "KAGE_DEV_FAKE";

import type { Api, Listeners } from "../src/ipc/api";
import type {
  Bookmark,
  Segment,
  SessionDetail,
  SessionState,
  SessionStatus,
  SessionSummary,
} from "../src/ipc/types";

interface Stored {
  summary: SessionSummary;
  segments: Segment[];
  bookmarks: Bookmark[];
  notes: { markdown: string; version: number } | null;
  audio: boolean;
  notesUnreadable?: boolean;
}

const MINE = [
  "Bom dia, pessoal. Todo mundo me ouve bem?",
  "Podemos começar pelo cronograma da entrega.",
  "Eu fico com a revisão do orçamento até quinta.",
  "Faz sentido. Vou anotar como decisão.",
  "E sobre o contrato com o fornecedor, alguém tem novidade?",
];
const THEIRS = [
  "Ouvimos bem, sim. Bom dia!",
  "O cronograma está em dia, mas a parte de testes depende do ambiente novo, que só fica pronto na semana que vem. Se atrasar mais do que isso, precisamos mover a data combinada com o cliente.",
  "Perfeito. O orçamento atual está em quarenta e dois mil.",
  "O fornecedor respondeu ontem e pediu mais uma semana.",
  "Combinado. Próxima reunião na terça, no mesmo horário.",
];

function talk(session_id: string, count: number): Segment[] {
  return Array.from({ length: count }, (_, i) => {
    const mine = i % 2 === 0;
    const start_ms = i * 5_400;
    return {
      session_id,
      start_ms,
      end_ms: start_ms + 4_800,
      channel: mine ? "LocalMic" : "SystemAudio",
      speaker_id: null,
      text: (mine ? MINE : THEIRS)[(i >> 1) % 5] ?? "",
      is_final: true,
      provider: "inventado",
      confidence: null,
      language: "pt-BR",
    } satisfies Segment;
  });
}

const HOUR = 3_600_000;

function stored(
  n: number,
  title: string,
  hoursAgo: number,
  lines: number,
  status: SessionStatus = "completed",
): Stored {
  const session_id = `sessao-${n}`;
  const started = Date.now() - hoursAgo * HOUR;
  const duration_ms = lines * 5_400;
  return {
    summary: {
      session_id,
      title,
      started_at: new Date(started).toISOString(),
      ended_at: new Date(started + duration_ms).toISOString(),
      duration_ms,
      capture_mode: "MeetingDualTrack",
      status,
      dir_path: "/inventado",
      segment_count: lines,
    },
    segments: talk(session_id, lines),
    bookmarks: [],
    notes: null,
    audio: true,
  };
}

function sessions(scene: string): Stored[] {
  if (scene === "vazio") return [];
  const all = [
    stored(1, "Planejamento da entrega", 2, 220),
    stored(2, "Conversa com o fornecedor", 5, 90, "recovered"),
    stored(3, "Revisão do orçamento anual com o time financeiro e a diretoria", 26, 400),
    // Três horas de fala: a medida de desempenho.
    stored(4, "Oficina de três horas", 50, 2_000),
    stored(5, "<b>Título</b> com <script>alert(1)</script> \u202Ee texto invertido", 75, 12),
    // Gravada pelo atalho: sem título.
    stored(6, "", 120, 60, "failed"),
  ];
  for (let n = 7; n < 130; n += 1) all.push(stored(n, `Reunião semanal ${130 - n}`, n * 30, 40));
  const [first, second, , , , sixth] = all;
  if (first) {
    first.notes = {
      markdown:
        "# Planejamento\n\n- [x] Cronograma confirmado\n- [ ] Revisar o orçamento até quinta\n- [ ] Cobrar o fornecedor\n\nDecisão: a data com o cliente só muda se o ambiente novo atrasar.",
      version: 1,
    };
    first.bookmarks = [
      [16_000, "Cronograma"],
      [64_000, null],
      [195_000, "Decisão sobre a data do cliente"],
    ].map(([timestamp_ms, label], i) => ({
      id: `m${i}`,
      timestamp_ms: timestamp_ms as number,
      label: label as string | null,
      created_at: "",
    }));
  }
  if (second) second.audio = false;
  if (sixth) sixth.notesUnreadable = true;
  return all;
}

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

export class FakeRust implements Api {
  private on: Listeners | null = null;
  private state: SessionState = { phase: "idle" };
  readonly all: Stored[];
  /** O próximo salvamento falha. */
  failSaves = false;

  constructor(readonly scene: string) {
    this.all = sessions(scene);
  }

  private find(id: string): Stored {
    const found = this.all.find((s) => s.summary.session_id === id);
    if (!found) throw { code: "not_found", message: "a sessão não existe" };
    return found;
  }

  private setState(state: SessionState) {
    this.state = state;
    this.on?.sessionState(state);
  }

  /** Outro programa muda o arquivo de notas. */
  editOutside(id: string, markdown: string) {
    const session = this.find(id);
    session.notes = { markdown, version: (session.notes?.version ?? 0) + 1 };
  }

  async listen(listeners: Listeners) {
    this.on = listeners;
  }

  async sessionState() {
    if (this.scene === "erro") throw { code: "unavailable", message: "sem acesso à pasta" };
    return this.state;
  }

  async permissions() {
    const missing = this.scene === "permissoes";
    return {
      microphone: missing ? ("denied" as const) : ("authorized" as const),
      speech_recognition: missing ? ("not_determined" as const) : ("authorized" as const),
      system_audio: "not_queryable" as const,
    };
  }

  async start(title: string | null) {
    const session = stored(1000 + this.all.length, title ?? "", 0, 0, "recording");
    session.audio = false;
    const { session_id, started_at } = session.summary;
    this.setState({ phase: "starting", session_id });
    await wait(300);
    this.all.unshift(session);
    this.setState({ phase: "recording", session_id, started_at, transcribing: true });
    void this.speak(session);
    return session_id;
  }

  private async speak(session: Stored) {
    const { session_id } = session.summary;
    for (const segment of talk(session_id, 200)) {
      const words = segment.text.split(" ");
      for (let n = 2; n < words.length; n += 3) {
        await wait(150);
        if (this.state.phase !== "recording") return;
        const text = words.slice(0, n).join(" ");
        const { channel } = segment;
        this.on?.coreEvent({ type: "transcript_partial", session_id, channel, text });
      }
      session.segments.push(segment);
      this.on?.coreEvent({ type: "transcript_segment_ready", segment });
    }
  }

  warn(message: string) {
    if (this.state.phase === "idle") return;
    const { session_id } = this.state;
    this.on?.coreEvent({ type: "session_warning", session_id, message });
  }

  async stop(session_id: string) {
    this.setState({ phase: "stopping", session_id });
    await wait(500);
    const session = this.find(session_id);
    session.summary.status = "completed";
    session.summary.duration_ms = Date.now() - Date.parse(session.summary.started_at);
    session.audio = true;
    this.setState({ phase: "idle" });
    return {
      session_id,
      status: "completed" as const,
      ended_at: new Date().toISOString(),
      segment_count: session.segments.length,
      warnings: [],
    };
  }

  async bookmark(session_id: string) {
    const session = this.find(session_id);
    const timestamp_ms = Date.now() - Date.parse(session.summary.started_at);
    const bookmark = { id: String(timestamp_ms), timestamp_ms, label: null, created_at: "" };
    session.bookmarks.push(bookmark);
    this.on?.coreEvent({ type: "bookmark_added", session_id, timestamp_ms, label: null });
    return bookmark;
  }

  async list(limit: number, offset: number) {
    return this.all.slice(offset, offset + limit).map((s) => ({ ...s.summary }));
  }

  async detail(id: string): Promise<SessionDetail> {
    const { summary, segments, bookmarks, notes, audio, notesUnreadable } = this.find(id);
    return structuredClone({
      metadata: { ...summary, speakers: {} },
      segments,
      bookmarks,
      notes: notes && { markdown: notes.markdown, sha256: `v${notes.version}` },
      audio_path: audio ? "/dev-audio.wav" : null,
      warnings: notesUnreadable ? [{ file: "notes.md", message: "não é UTF-8" }] : [],
    });
  }

  async search(query: string) {
    await wait(80);
    const word = query.trim().split(/\s+/)[0] ?? "";
    const pattern = new RegExp(word.replace(/[^\p{L}\p{N}]/gu, ""), "iu");
    return this.all.flatMap(({ summary, segments }) => {
      const hit = segments.find((s) => pattern.test(s.text));
      if (!hit) return [];
      const snippet = `…${hit.text.replace(/[\p{L}\p{N}]+/gu, (w) => (pattern.test(w) ? `[${w}]` : w))}…`;
      return [{ ...summary, score: 1, snippet, matched_start_ms: hit.start_ms }];
    });
  }

  async saveNotes(id: string, markdown: string, expectedSha: string) {
    await wait(150);
    if (this.failSaves) throw { code: "storage", message: "falha de leitura ou escrita" };
    const session = this.find(id);
    const current = session.notes ? `v${session.notes.version}` : "";
    if (current !== expectedSha) throw { code: "conflict", message: "o arquivo mudou" };
    session.notes = { markdown, version: (session.notes?.version ?? 0) + 1 };
    return `v${session.notes.version}`;
  }

  async notesSettled() {}

  async hideAll() {}

  audioUrl = (path: string) => path;
}
