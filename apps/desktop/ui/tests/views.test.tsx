import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, test } from "vitest";

import { App } from "../src/core/app";
import type { SessionDetail, SessionState } from "../src/ipc/types";
import { missingPermissions } from "../src/ui/Banners";
import { Main } from "../src/ui/Main";
import { CONFLICT, detail, DISK_ERROR, FakeApi, FakeClock, segment, summary } from "./support";

const HOSTILE = `<img src=x onerror="alert(1)"><script>alert(2)</script>[x](https://mal.example)`;

let api: FakeApi;
let clock: FakeClock;
let app: App;

beforeEach(async () => {
  api = new FakeApi();
  clock = new FakeClock();
  app = new App(api, clock);
  void app.start();
  await clock.advance(0);
});

const html = () => renderToStaticMarkup(<Main app={app} audioUrl={api.audioUrl} />);
/** Só o que se lê, sem as marcas. */
const text = () => html().replace(/<[^>]*>/g, " ").replace(/\s+/g, " ");

async function ready(state: SessionState = { phase: "idle" }, items = [summary("a")]) {
  await api.reply("state", state);
  await api.reply("list", items);
}

async function open(id: string, value: SessionDetail) {
  app.select(id);
  await api.reply("detail", value);
}

describe("lista", () => {
  test("carregando, vazia e com erro têm textos próprios", async () => {
    expect(text()).toContain("Carregando as sessões…");
    expect(text()).toContain("Abrindo as gravações…");
    await api.reply("state", { phase: "idle" });
    await api.fail("list", DISK_ERROR);
    expect(text()).toContain("A lista não abriu. Não foi possível ler ou gravar no disco.");
    void app.loadList();
    await api.reply("list", []);
    expect(text()).toContain("Nenhuma sessão ainda.");
  });

  test("mostra título, duração e estado", async () => {
    await ready({ phase: "idle" }, [
      summary("a", { title: "Orçamento", status: "recovered" }),
      summary("b", { status: "recording", duration_ms: 0 }),
    ]);
    expect(text()).toContain("Orçamento");
    expect(text()).toContain("30 min");
    expect(text()).toContain("Recuperada");
    expect(text()).toContain("Não finalizada");
  });
});

test("uma sessão sem título é nomeada na lista, na busca, no topo e nos avisos", async () => {
  const items = [summary("a", { title: "" }), summary("b", { title: "  " })];
  await ready({ phase: "idle" }, items);
  const times = () => text().split("Sem título").length - 1;
  expect(times()).toBe(2);
  const value = detail("a");
  value.metadata.title = "";
  await open("a", value);
  expect(html()).toContain('<h1 dir="auto">Sem título</h1>');
  app.notes.send("a", { type: "edited", text: "x" });
  app.notes.flushAll();
  await api.fail("save", DISK_ERROR);
  app.select("b");
  expect(text()).toContain("Há notas por salvar em Sem título .");
  app.search("ata");
  await clock.advance(1_000);
  await api.reply("search", [
    { ...summary("a", { title: "" }), snippet: "", score: 1, matched_start_ms: null },
  ]);
  expect(html()).toContain('<span class="row-title" dir="auto">Sem título</span>');
});

test("o título digitado continua no campo se a gravação não começar", async () => {
  await ready();
  app.setTitle("Semanal");
  void app.startRecording();
  await api.fail("start", { code: "start_failed", message: "" });
  expect(html()).toContain('value="Semanal"');
});

describe("texto hostil", () => {
  test("título, transcrição, notas, marcador, busca e aviso são só texto", async () => {
    await ready({ phase: "idle" }, [summary("a", { title: HOSTILE })]);
    const value = detail("a", [HOSTILE, "sha"], {
      segments: [segment(0, HOSTILE)],
      bookmarks: [{ id: "m", timestamp_ms: 0, label: HOSTILE, created_at: "" }],
    });
    value.metadata.title = HOSTILE;
    await open("a", value);
    const message = HOSTILE;
    api.listeners?.coreEvent({ type: "session_warning", session_id: "a", message });
    const page = html();
    app.search("img");
    await clock.advance(1_000);
    await api.reply("search", [
      { ...summary("a"), title: HOSTILE, snippet: `<[img] src=x>`, score: 1, matched_start_ms: 0 },
    ]);
    const results = html();
    for (const out of [page, results]) {
      expect(out).not.toMatch(/<img|<script|<a /);
      expect(out).not.toContain("onerror=\"");
    }
    expect(page.split("&lt;img src=x").length - 1).toBe(6);
    expect(results).toContain("&lt;<mark>img</mark> src=x&gt;");
  });
});

describe("sessão", () => {
  test("abre o áudio só por audio_path e não mostra caminhos", async () => {
    await ready();
    await open("a", detail("a"));
    expect(html()).toContain(`src="${api.audioUrl("/Users/ana/Meetings/a/audio.flac")}"`);
    expect(text()).not.toContain("/Users");
    expect(text()).toContain("vamos começar");
    expect(html()).toContain("Ouvir a partir de 00:02");
  });

  test("sem áudio, a transcrição continua legível", async () => {
    await ready();
    await open("a", detail("a", null, { audio_path: null }));
    expect(html()).not.toContain("<audio");
    expect(text()).toContain("Esta sessão não tem áudio.");
    expect(text()).toContain("vamos começar");
  });

  test("arquivos ilegíveis são explicados sem a mensagem interna", async () => {
    await ready();
    const warnings = [
      { file: "transcript.json", message: "erro em /Users/ana/x" },
      { file: "notes.md", message: "não é UTF-8" },
    ];
    await open("a", detail("a", null, { warnings }));
    expect(text()).toContain("O arquivo da transcrição não pôde ser lido.");
    expect(text()).toContain("a edição fica bloqueada");
    expect(html()).not.toContain("<textarea");
    expect(text()).not.toContain("/Users");
  });

  test("uma sessão que sumiu ainda mostra o texto por salvar", async () => {
    await ready();
    await open("a", detail("a"));
    app.notes.send("a", { type: "edited", text: "não perca isto" });
    app.select("b");
    app.select("a");
    await api.fail("detail", { code: "not_found", message: "" });
    await api.fail("detail", { code: "not_found", message: "" });
    expect(text()).toContain("A sessão não abriu. Esta sessão não existe mais no disco.");
    expect(html()).toContain("não perca isto</textarea>");
  });

  test("gravando, junta os finais ao vivo e o parcial; depois, vale o que foi salvo", async () => {
    const state: SessionState = {
      phase: "recording",
      session_id: "a",
      started_at: new Date().toISOString(),
      transcribing: false,
    };
    await ready(state, [summary("a", { status: "recording" })]);
    const value = detail("a", null, { audio_path: null });
    value.metadata.status = "recording";
    await open("a", value);
    const say = (s: ReturnType<typeof segment>) =>
      api.listeners?.coreEvent({ type: "transcript_segment_ready", segment: s });
    say(segment(2_000, "vamos começar"));
    say(segment(4_000, "frase ao vivo"));
    const channel = "SystemAudio";
    api.listeners?.coreEvent({ type: "transcript_partial", session_id: "a", channel, text: "e en" });
    expect(text().split("vamos começar")).toHaveLength(2);
    expect(text()).toContain("frase ao vivo");
    expect(text()).toContain("e en…");
    expect(text()).toContain("só áudio");
    expect(text()).toContain("Parar");

    api.listeners?.sessionState({ phase: "idle" });
    await api.reply("detail", detail("a"));
    expect(text()).not.toContain("frase ao vivo");
    expect(text()).toContain("Gravar");
  });
});

describe("notas", () => {
  test("o conflito mostra as duas versões e as duas escolhas", async () => {
    await ready();
    await open("a", detail("a", ["", "sha0"]));
    app.notes.send("a", { type: "edited", text: "a minha" });
    app.notes.flushAll();
    expect(text()).toContain("Salvando…");
    await api.fail("save", CONFLICT);
    await api.reply("detail", detail("a", ["a de fora", "sha9"]));
    expect(text()).toContain("a de fora");
    expect(html()).toContain("a minha</textarea>");
    expect(text()).toContain("Ficar com a do disco");
    expect(text()).toContain("Ficar com a minha");
    app.select("b");
    expect(text()).toContain("Há notas por salvar em Sessão a .");
  });

  test("um erro diz que o texto continua ali", async () => {
    await ready();
    await open("a", detail("a"));
    app.notes.send("a", { type: "edited", text: "x" });
    app.notes.flushAll();
    await api.fail("save", DISK_ERROR);
    expect(text()).toContain("O seu texto continua aqui e o app vai tentar de novo.");
    expect(text()).toContain("Salvar agora");
  });
});

test("o que falta de permissão manda para o menu da barra", () => {
  const ok = { microphone: "authorized", system_audio: "not_queryable" } as const;
  expect(missingPermissions({ ...ok, speech_recognition: "authorized" })).toEqual([]);
  for (const speech_recognition of ["not_determined", "denied", "restricted"] as const) {
    const [only] = missingPermissions({ ...ok, speech_recognition });
    expect(only).toContain("na barra de menus");
  }
  expect(
    missingPermissions({ ...ok, microphone: "denied", speech_recognition: "authorized" }),
  ).toHaveLength(1);
});
