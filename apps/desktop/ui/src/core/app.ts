// O estado da janela e o que muda nele. Sem React e sem Tauri: o IPC e o relógio são injetados.

import type { Api } from "../ipc/api";
import type {
  CoreEvent,
  Permissions,
  SearchHit,
  SessionDetail,
  SessionId,
  SessionState,
  SessionSummary,
} from "../ipc/types";
import type { Clock } from "./clock";
import { toFailure, type Failure } from "./errors";
import { addNotices, dismissNotices, isKnown, onLiveEvent, sessionOf, type LiveById } from "./live";
import type { Notes } from "./notes";
import { notesIn, NotesKeeper } from "./notesKeeper";
import { reuseSegments } from "./transcript";

export const PAGE = 50;
/** O máximo que `list_sessions` aceita por vez. */
const MAX_PAGE = 200;
export const SEARCH_AFTER_MS = 200;
/** Se as gravações não abrirem, nenhum evento avisa: enquanto abrem, é preciso perguntar. */
const OPENING_POLL_MS = 2_000;

export type Core =
  | { kind: "opening" }
  | { kind: "ready"; state: SessionState }
  | { kind: "unavailable"; failure: Failure };

export interface ListState {
  items: SessionSummary[];
  /** A primeira carga ainda não terminou. */
  loading: boolean;
  loadingMore: boolean;
  hasMore: boolean;
  failure: Failure | null;
}

export interface SearchState {
  query: string;
  searching: boolean;
  /** `null` = sem busca. */
  hits: SearchHit[] | null;
  /** A busca que trouxe `hits`: pode ser anterior a `query`. */
  hitsFor: string;
  failure: Failure | null;
}

export interface DetailState {
  value: SessionDetail | null;
  failure: Failure | null;
}

/** Um instante a mostrar. Um objeto novo a cada pedido, para repetir o mesmo valer de novo. */
export interface Cue {
  ms: number;
}

export interface AppState {
  core: Core;
  permissions: Permissions | null;
  live: LiveById;
  list: ListState;
  search: SearchState;
  selected: SessionId | null;
  detail: DetailState;
  notes: Readonly<Record<SessionId, Notes>>;
  cue: Cue | null;
  /** O pedido que espera resposta. Parar durante o início cancela o início. */
  asking: "start" | "stop" | null;
  recordingFailure: Failure | null;
  /** O título digitado para a próxima gravação. */
  title: string;
  /** O último marcador gravado nesta sessão. */
  marked: { session: SessionId; ms: number } | null;
}

const NO_SEARCH: SearchState = {
  query: "",
  searching: false,
  hits: null,
  hitsFor: "",
  failure: null,
};

const INITIAL: AppState = {
  core: { kind: "opening" },
  permissions: null,
  live: {},
  list: { items: [], loading: true, loadingMore: false, hasMore: false, failure: null },
  search: NO_SEARCH,
  selected: null,
  detail: { value: null, failure: null },
  notes: {},
  cue: null,
  asking: null,
  recordingFailure: null,
  title: "",
  marked: null,
};

export function activeSession(core: Core): SessionId | null {
  return core.kind === "ready" && core.state.phase !== "idle" ? core.state.session_id : null;
}

export class App {
  private state = INITIAL;
  private readonly watchers = new Set<() => void>();
  readonly notes: NotesKeeper;

  /** Cada leitura leva um número; só a resposta da mais nova vale. */
  private listRun = 0;
  private rereading = false;
  private detailRun = 0;
  private searchRun = 0;
  private stateRun = 0;
  private cancelSearch = () => {};
  private cancelPoll = () => {};

  constructor(
    private readonly api: Api,
    private readonly clock: Clock,
  ) {
    this.notes = new NotesKeeper(api, clock, (notes) => this.set({ notes }));
  }

  readonly subscribe = (watcher: () => void): (() => void) => {
    this.watchers.add(watcher);
    return () => this.watchers.delete(watcher);
  };

  readonly get = (): AppState => this.state;

  private set(change: Partial<AppState>): void {
    this.state = { ...this.state, ...change };
    for (const watcher of this.watchers) watcher();
  }

  /** Ouve antes de perguntar: uma mudança no meio não se perde. */
  async start(): Promise<void> {
    try {
      await this.api.listen({
        coreEvent: (event) => this.onCoreEvent(event),
        sessionState: (state) => {
          // Mais novo que a resposta de uma pergunta ainda em curso.
          this.stateRun += 1;
          this.onState(state);
        },
        eventsLost: () => this.refresh(),
        closing: () => void this.close(),
      });
    } catch (error) {
      this.set({ core: { kind: "unavailable", failure: toFailure(error) } });
      return;
    }
    void this.askPermissions();
    await this.askState();
  }

  /** O app vai sair, e só espera um pouco: salva o que falta e avisa. */
  private async close(): Promise<void> {
    await this.notes.finish();
    // Sem resposta, o app sai do mesmo jeito, no prazo dele.
    await this.api.notesSettled().catch(() => {});
  }

  /** A janela voltou ao foco, ou eventos se perderam: relê tudo, sem mexer no que está na tela. */
  refresh(): void {
    void this.askState();
    void this.askPermissions();
    this.reload();
  }

  private reload(): void {
    if (this.state.core.kind !== "ready") return;
    void this.loadList();
    void this.loadDetail();
  }

  // --- gravação ---

  private async askState(): Promise<void> {
    this.cancelPoll();
    const run = ++this.stateRun;
    try {
      const state = await this.api.sessionState();
      if (run === this.stateRun) this.onState(state);
    } catch (error) {
      if (run !== this.stateRun) return;
      const failure = toFailure(error);
      if (failure.code === "not_ready") {
        this.set({ core: { kind: "opening" } });
        this.cancelPoll = this.clock.after(OPENING_POLL_MS, () => void this.askState());
      } else {
        const { list } = this.state;
        this.set({
          core: { kind: "unavailable", failure },
          list: { ...list, loading: false, failure: list.items.length ? null : failure },
        });
      }
    }
  }

  private onState(state: SessionState): void {
    this.cancelPoll();
    const before = this.state.core;
    this.set({ core: { kind: "ready", state } });
    if (before.kind !== "ready") return this.reload();
    const changed =
      before.state.phase !== state.phase ||
      activeSession(before) !== activeSession(this.state.core);
    if (!changed) return;
    if (state.phase === "starting") this.set({ recordingFailure: null });
    if (state.phase === "idle" || state.phase === "recording") this.reload();
    // A primeira gravação é que faz o macOS pedir o microfone.
    if (state.phase === "recording") void this.askPermissions();
  }

  private onCoreEvent(event: CoreEvent): void {
    if (!isKnown(event)) return;
    this.set({ live: onLiveEvent(this.state.live, event) });
    if (event.type === "bookmark_added") {
      this.set({ marked: { session: event.session_id, ms: event.timestamp_ms } });
    }
    if (event.type === "session_completed" || event.type === "session_failed") {
      void this.loadList();
      if (sessionOf(event) === this.state.selected) void this.loadDetail();
    }
  }

  private async askPermissions(): Promise<void> {
    try {
      this.set({ permissions: await this.api.permissions() });
    } catch {
      // Sem a resposta, a janela só deixa de avisar o que falta; o menu continua avisando.
    }
  }

  setTitle(title: string): void {
    this.set({ title });
  }

  async startRecording(): Promise<void> {
    if (this.state.asking) return;
    const selected = this.state.selected;
    this.set({ asking: "start", recordingFailure: null });
    try {
      const id = await this.api.start(this.state.title.trim() || null);
      // Só agora: se a gravação não começar, o título continua no campo.
      this.set({ title: "" });
      // Mostra a gravação nova, a menos que o usuário já tenha ido para outra sessão.
      if (this.state.selected === selected) this.select(id);
    } catch (error) {
      this.failRecording(error, "canceled");
    } finally {
      if (this.state.asking === "start") this.set({ asking: null });
    }
  }

  async stopRecording(): Promise<void> {
    const id = activeSession(this.state.core);
    if (this.state.asking === "stop" || id === null) return;
    this.set({ asking: "stop", recordingFailure: null });
    try {
      const { warnings } = await this.api.stop(id);
      this.set({ live: addNotices(this.state.live, id, warnings) });
    } catch (error) {
      this.failRecording(error, "not_active");
    } finally {
      this.set({ asking: null });
    }
  }

  async bookmark(): Promise<void> {
    const id = activeSession(this.state.core);
    if (id === null) return;
    try {
      const { timestamp_ms } = await this.api.bookmark(id);
      this.set({ marked: { session: id, ms: timestamp_ms }, recordingFailure: null });
    } catch (error) {
      this.failRecording(error, "not_active");
    }
  }

  /** `expected`: o código que só diz que o usuário já conseguiu o que queria. */
  private failRecording(error: unknown, expected: string): void {
    const failure = toFailure(error);
    if (failure.code !== expected) this.set({ recordingFailure: failure });
  }

  dismissNotices(id: SessionId): void {
    this.set({ live: dismissNotices(this.state.live, id) });
  }

  hideAll(): void {
    this.notes.flushAll();
    void this.api.hideAll().catch(() => {});
  }

  // --- lista ---

  /** Relê o tanto que já está na tela. */
  async loadList(): Promise<void> {
    const run = ++this.listRun;
    this.rereading = true;
    const wanted = Math.max(PAGE, this.state.list.items.length);
    try {
      // Uma a mais que o pedido: só ela diz se a lista continua.
      const rows: SessionSummary[] = [];
      for (let ended = false; !ended && rows.length <= wanted; ) {
        const limit = Math.min(MAX_PAGE, wanted + 1 - rows.length);
        const page = await this.api.list(limit, rows.length);
        if (run !== this.listRun) return;
        rows.push(...page);
        ended = page.length < limit;
      }
      this.rereading = false;
      const items = append([], rows.slice(0, wanted));
      const hasMore = rows.length > wanted;
      // A página seguinte, pedida antes ou durante a releitura, vem depois dela.
      const more = this.state.list.loadingMore;
      this.set({ list: { items, hasMore, loading: false, loadingMore: false, failure: null } });
      if (more) void this.loadMore();
    } catch (error) {
      if (run !== this.listRun) return;
      this.rereading = false;
      const failure = toFailure(error);
      this.set({ list: { ...this.state.list, loading: false, loadingMore: false, failure } });
    }
  }

  async loadMore(): Promise<void> {
    const { list } = this.state;
    if (!list.hasMore || list.loadingMore || list.loading) return;
    if (this.rereading) {
      this.set({ list: { ...list, loadingMore: true } });
      return;
    }
    const run = ++this.listRun;
    this.set({ list: { ...list, loadingMore: true, failure: null } });
    try {
      const page = await this.api.list(PAGE + 1, list.items.length);
      if (run !== this.listRun) return;
      const items = append(list.items, page.slice(0, PAGE));
      const hasMore = page.length > PAGE;
      this.set({ list: { ...this.state.list, items, hasMore, loadingMore: false } });
    } catch (error) {
      if (run !== this.listRun) return;
      const failure = toFailure(error);
      this.set({ list: { ...this.state.list, loadingMore: false, failure } });
    }
  }

  // --- busca ---

  search(query: string): void {
    this.cancelSearch();
    const run = ++this.searchRun;
    // Sem letra nem número não há o que buscar.
    if (!/[\p{L}\p{N}]/u.test(query)) {
      this.set({ search: { ...NO_SEARCH, query } });
      return;
    }
    this.set({ search: { ...this.state.search, query, searching: true } });
    this.cancelSearch = this.clock.after(SEARCH_AFTER_MS, async () => {
      try {
        const hits = await this.api.search(query);
        if (run !== this.searchRun) return;
        this.set({ search: { query, searching: false, hits, hitsFor: query, failure: null } });
      } catch (error) {
        if (run !== this.searchRun) return;
        const failure = toFailure(error);
        this.set({ search: { query, searching: false, hits: null, hitsFor: "", failure } });
      }
    });
  }

  // --- sessão aberta ---

  /** `ms`: o instante a mostrar ao abrir. */
  select(id: SessionId, ms: number | null = null): void {
    const cue = ms === null ? null : { ms };
    if (id === this.state.selected) {
      if (cue) this.set({ cue });
      return;
    }
    // Salva já o que faltava na anterior.
    this.notes.show(id);
    this.set({ selected: id, detail: { value: null, failure: null }, cue });
    void this.loadDetail();
  }

  async loadDetail(): Promise<void> {
    const id = this.state.selected;
    if (id === null) return;
    const run = ++this.detailRun;
    const epoch = this.notes.epoch(id);
    try {
      const read = await this.api.detail(id);
      if (run !== this.detailRun) return;
      const old = this.state.detail.value;
      const segments = old ? reuseSegments(old.segments, read.segments) : read.segments;
      this.set({ detail: { value: { ...read, segments }, failure: null } });
      this.notes.loaded(id, notesIn(read), epoch);
    } catch (error) {
      if (run !== this.detailRun) return;
      this.set({ detail: { ...this.state.detail, failure: toFailure(error) } });
    }
  }
}

/** Uma sessão nova empurra as outras, e a página seguinte repete a última: fica uma só. */
function append(items: SessionSummary[], page: SessionSummary[]): SessionSummary[] {
  return [...new Map([...items, ...page].map((item) => [item.session_id, item])).values()];
}
