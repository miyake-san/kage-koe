import { beforeEach, describe, expect, test } from "vitest";

import { App, PAGE, SEARCH_AFTER_MS } from "../src/core/app";
import type { CoreEvent, SearchHit, SessionState } from "../src/ipc/types";
import { detail, DISK_ERROR, FakeApi, FakeClock, segment, summary } from "./support";

let api: FakeApi;
let clock: FakeClock;
let app: App;

beforeEach(() => {
  api = new FakeApi();
  clock = new FakeClock();
  app = new App(api, clock);
});

const recording = (session_id: string): SessionState => ({
  phase: "recording",
  session_id,
  started_at: "2026-12-30T12:00:00Z",
  transcribing: true,
});
const emit = (event: CoreEvent) => api.listeners?.coreEvent(event);
const say = (state: SessionState) => api.listeners?.sessionState(state);
const page = (from: number, count: number) =>
  Array.from({ length: count }, (_, i) => summary(`s${from + i}`));
const ids = () => app.get().list.items.map((item) => item.session_id);

async function ready(items = page(0, 3)) {
  void app.start();
  await clock.advance(0);
  await api.reply("state", { phase: "idle" });
  await api.reply("list", items);
}

describe("abertura", () => {
  test("ouve os eventos antes de perguntar o estado", async () => {
    await ready();
    expect(api.log.indexOf("listen")).toBeLessThan(api.log.indexOf("state"));
    expect(app.get().core).toEqual({ kind: "ready", state: { phase: "idle" } });
    expect(ids()).toEqual(["s0", "s1", "s2"]);
  });

  test("um evento durante a pergunta vale mais que a resposta", async () => {
    void app.start();
    await clock.advance(0);
    say(recording("a"));
    await api.reply("state", { phase: "idle" });
    expect(app.get().core).toEqual({ kind: "ready", state: recording("a") });
  });

  test("enquanto abre, espera o evento e pergunta de novo", async () => {
    void app.start();
    await clock.advance(0);
    await api.fail("state", { code: "not_ready", message: "abrindo" });
    expect(app.get().core.kind).toBe("opening");
    expect(api.count("list")).toBe(0);
    await clock.advance(2_000);
    // Uma falha na abertura não gera evento: só a pergunta descobre.
    await api.fail("state", { code: "unavailable", message: "sem acesso a /Users/ana/x" });
    const { core, list } = app.get();
    expect(core.kind).toBe("unavailable");
    expect(list).toMatchObject({ loading: false, failure: { code: "unavailable" } });
    expect(JSON.stringify(core)).not.toContain("/Users");
  });

  test("o evento de pronto carrega a lista", async () => {
    void app.start();
    await clock.advance(0);
    await api.fail("state", { code: "not_ready", message: "abrindo" });
    say({ phase: "idle" });
    await api.reply("list", page(0, 1));
    expect(ids()).toEqual(["s0"]);
    await clock.advance(10_000);
    expect(api.count("state")).toBe(0);
  });
});

describe("lista", () => {
  test("carrega em páginas, sem repetir uma sessão empurrada por outra nova", async () => {
    await ready(page(0, PAGE + 1));
    expect(ids()).toHaveLength(PAGE);
    void app.loadMore();
    void app.loadMore();
    expect(api.count("list")).toBe(1);
    // Uma a mais, só para saber se há outra página.
    expect(api.args("list")).toEqual([PAGE + 1, PAGE]);
    await api.reply("list", page(PAGE - 1, 10));
    expect(ids()).toHaveLength(PAGE + 9);
    expect(app.get().list.hasMore).toBe(false);
  });

  test("a releitura traz tudo o que já estava na tela", async () => {
    await ready(page(0, PAGE + 1));
    void app.loadMore();
    await api.reply("list", page(PAGE, PAGE + 1));
    app.refresh();
    expect(api.args("list")).toEqual([2 * PAGE + 1, 0]);
    await api.reply("list", page(0, 2 * PAGE + 1));
    expect(ids()).toHaveLength(2 * PAGE);
    expect(app.get().list.hasMore).toBe(true);
  });

  test("uma lista completa continua completa ao ser relida", async () => {
    for (const total of [PAGE, PAGE + 9, 2 * PAGE]) {
      api = new FakeApi();
      app = new App(api, clock);
      const all = page(0, total);
      const answer = async () => {
        const [limit, offset] = api.args("list") as [number, number];
        await api.reply("list", all.slice(offset, offset + limit));
      };
      void app.start();
      await clock.advance(0);
      await api.reply("state", { phase: "idle" });
      await answer();
      if (total > PAGE) {
        expect(app.get().list.hasMore).toBe(true);
        void app.loadMore();
        await answer();
      }
      expect(ids()).toHaveLength(total);
      expect(app.get().list.hasMore).toBe(false);
      app.refresh();
      await answer();
      expect(app.get().list.hasMore).toBe(false);
      // Mas uma sessão nova aparece.
      all.unshift(summary("nova"));
      app.refresh();
      await answer();
      expect(ids()[0]).toBe("nova");
      expect(app.get().list.hasMore).toBe(true);
    }
  });

  test("mais de uma leva do Rust não corta nem repete", async () => {
    const all = page(0, 260);
    const answer = async () => {
      const [limit, offset] = api.args("list") as [number, number];
      expect(limit).toBeLessThanOrEqual(200);
      await api.reply("list", all.slice(offset, offset + limit));
    };
    await ready(all.slice(0, PAGE + 1));
    while (app.get().list.hasMore) {
      void app.loadMore();
      await answer();
    }
    app.refresh();
    while (api.count("list")) await answer();
    expect(new Set(ids()).size).toBe(260);
    expect(app.get().list.hasMore).toBe(false);
  });

  test("carregar mais e reler ao mesmo tempo: valem os dois", async () => {
    for (const moreFirst of [true, false]) {
      api = new FakeApi();
      app = new App(api, clock);
      await ready(page(0, PAGE + 1));
      if (moreFirst) void app.loadMore();
      app.refresh();
      if (!moreFirst) void app.loadMore();
      expect(app.get().list.loadingMore).toBe(true);
      // Uma sessão gravada nesse meio-tempo: só a releitura a traz.
      const all = [summary("nova"), ...page(0, 70)];
      while (api.count("list")) {
        const [limit, offset] = api.args("list") as [number, number];
        await api.reply("list", all.slice(offset, offset + limit));
      }
      expect(ids()[0]).toBe("nova");
      expect(ids()).toHaveLength(71);
      expect(app.get().list).toMatchObject({ loadingMore: false, hasMore: false });
    }
  });

  test("um erro não apaga o que já estava na tela", async () => {
    await ready();
    app.refresh();
    await api.fail("list", DISK_ERROR);
    expect(ids()).toHaveLength(3);
    expect(app.get().list.failure?.code).toBe("storage");
  });

  test("relê no foco, no fim da gravação e quando eventos se perdem", async () => {
    await ready();
    const reads = () => api.log.filter((name) => name === "list").length;
    let before = reads();
    const grew = () => {
      const grown = reads() > before;
      before = reads();
      return grown;
    };
    app.refresh();
    expect(grew()).toBe(true);
    api.listeners?.eventsLost();
    expect(grew()).toBe(true);
    say(recording("a"));
    expect(grew()).toBe(true);
    say({ phase: "stopping", session_id: "a" });
    expect(grew()).toBe(false);
    say({ phase: "idle" });
    expect(grew()).toBe(true);
  });

  test("reler mantém a seleção e os objetos que não mudaram", async () => {
    await ready();
    app.select("s1");
    await api.reply("detail", detail("s1"));
    const before = app.get().detail.value;
    app.refresh();
    await api.reply("list", page(0, 3));
    await api.reply("detail", detail("s1"));
    expect(app.get().selected).toBe("s1");
    expect(app.get().detail.value?.segments).toBe(before?.segments);
  });
});

describe("busca", () => {
  const hit = (id: string): SearchHit => ({
    session_id: id,
    title: id,
    started_at: "2026-12-29T13:00:00Z",
    dir_path: "",
    score: 1,
    snippet: "",
    matched_start_ms: 4_000,
  });

  test("espera a pausa e ignora a resposta atrasada", async () => {
    app.search("a");
    await clock.advance(SEARCH_AFTER_MS - 1);
    app.search("at");
    await clock.advance(SEARCH_AFTER_MS);
    expect(api.args("search")).toEqual(["at"]);
    app.search("ata");
    await clock.advance(SEARCH_AFTER_MS);
    await api.reply("search", [hit("nova")], true);
    await api.reply("search", [hit("velha")]);
    expect(app.get().search).toMatchObject({ hitsFor: "ata", searching: false });
    expect(app.get().search.hits?.[0]?.session_id).toBe("nova");
  });

  test("a resposta também não vale depois de mudar ou limpar o texto", async () => {
    app.search("ata");
    await clock.advance(SEARCH_AFTER_MS);
    app.search("ata d");
    await api.reply("search", [hit("velha")]);
    expect(app.get().search.hits).toBeNull();
    app.search("");
    await clock.advance(SEARCH_AFTER_MS);
    expect(api.count("search")).toBe(0);
    expect(app.get().search).toMatchObject({ hits: null, searching: false });
  });

  test("só pontuação não busca", async () => {
    app.search(" \"* ");
    await clock.advance(SEARCH_AFTER_MS);
    expect(api.count("search")).toBe(0);
  });

  test("escolher um resultado leva ao instante, e de novo se repetido", async () => {
    app.select("a", 4_000);
    const first = app.get().cue;
    expect(first).toEqual({ ms: 4_000 });
    app.select("a", 4_000);
    expect(app.get().cue).not.toBe(first);
    expect(api.count("detail")).toBe(1);
  });
});

describe("gravação", () => {
  test("iniciar mostra a sessão nova; só o Idle libera outra", async () => {
    await ready();
    app.setTitle("  Semanal ");
    void app.startRecording();
    void app.startRecording();
    expect(api.count("start")).toBe(1);
    expect(api.args("start")).toEqual(["Semanal"]);
    say(recording("nova"));
    await api.reply("start", "nova");
    expect(app.get()).toMatchObject({ selected: "nova", asking: null, title: "" });

    void app.stopRecording();
    void app.stopRecording();
    expect(api.count("stop")).toBe(1);
    emit({ type: "session_completed", session_id: "nova" });
    expect(app.get().core).toEqual({ kind: "ready", state: recording("nova") });
    say({ phase: "idle" });
    // O evento traz o caminho cru; a resposta da parada, o que o Rust pôs no lugar dele.
    const raw = "só um canal em /Users/ana/Meetings/a b/x.wav (LocalMic)";
    emit({ type: "session_warning", session_id: "nova", message: raw });
    const warnings = ["só um canal em <caminho> (LocalMic)"];
    await api.reply("stop", { session_id: "nova", warnings });
    expect(app.get().live["nova"]?.notices.map((n) => n.text)).toEqual([
      "Só um canal em um arquivo (microfone)",
    ]);
  });

  test("iniciar não tira o usuário da sessão para onde ele foi", async () => {
    await ready();
    void app.startRecording();
    expect(api.args("start")).toEqual([null]);
    app.select("s2");
    await api.reply("start", "nova");
    expect(app.get().selected).toBe("s2");
  });

  test("parar durante o início cancela, sem mostrar erro", async () => {
    await ready();
    void app.startRecording();
    say({ phase: "starting", session_id: "nova" });
    void app.stopRecording();
    expect(api.args("stop")).toEqual(["nova"]);
    await api.fail("start", { code: "canceled", message: "" });
    expect(app.get()).toMatchObject({ asking: "stop", recordingFailure: null });
    await api.fail("stop", { code: "not_active", message: "" });
    expect(app.get()).toMatchObject({ asking: null, recordingFailure: null });
  });

  test("um início que falha é explicado e não apaga o título digitado", async () => {
    await ready();
    app.setTitle("Semanal");
    void app.startRecording();
    expect(app.get().title).toBe("Semanal");
    const message = "a gravação não começou: microfone negado";
    await api.fail("start", { code: "start_failed", message });
    expect(app.get().recordingFailure?.text).toBe(
      "A gravação não começou. Motivo: microfone negado",
    );
    expect(app.get().title).toBe("Semanal");
  });

  test("marca o instante, pela janela ou pelo atalho", async () => {
    await ready();
    void app.bookmark();
    expect(api.count("bookmark")).toBe(0);
    say(recording("a"));
    void app.bookmark();
    await api.reply("bookmark", { timestamp_ms: 5_000 });
    expect(app.get().marked).toEqual({ session: "a", ms: 5_000 });
    emit({ type: "bookmark_added", session_id: "a", timestamp_ms: 9_000, label: null });
    expect(app.get().marked).toEqual({ session: "a", ms: 9_000 });
  });

  test("os finais ficam guardados mesmo com outra sessão aberta", async () => {
    await ready();
    say(recording("a"));
    emit({ type: "transcript_segment_ready", segment: segment(0, "oi") });
    emit({ type: "other" });
    expect(app.get().live["a"]?.segments).toHaveLength(1);
  });
});

test("uma sessão que não abre mostra o erro e pode ser tentada de novo", async () => {
  app.select("a");
  await api.fail("detail", { code: "not_found", message: "" });
  expect(app.get().detail).toMatchObject({ value: null, failure: { code: "not_found" } });
  void app.loadDetail();
  await api.reply("detail", detail("a"));
  expect(app.get().detail.failure).toBeNull();
});
