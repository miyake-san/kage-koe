import { beforeEach, describe, expect, test } from "vitest";

import { App } from "../src/core/app";
import { normalizeEol, restoreEol } from "../src/core/eol";
import { isSettled, isUnsaved, SAVE_AFTER_MS, SAVE_AT_MOST_MS } from "../src/core/notes";
import type { SessionDetail } from "../src/ipc/types";
import { CONFLICT, detail, DISK_ERROR, FakeApi, FakeClock } from "./support";

let api: FakeApi;
let clock: FakeClock;
let app: App;

/** Uma sessão aberta, com estas notas no disco. */
async function open(id: string, notes: [string, string] | null) {
  app.select(id);
  await api.reply("detail", detail(id, notes), true);
}

const notes = (id = "a") => app.get().notes[id];
const type = (text: string, id = "a") => app.notes.send(id, { type: "edited", text });
/** Uma releitura do detalhe, como ao focar a janela. */
async function reread(found: [string, string] | null, id = "a") {
  void app.loadDetail();
  await api.reply("detail", detail(id, found), true);
}

beforeEach(() => {
  api = new FakeApi();
  clock = new FakeClock();
  app = new App(api, clock);
});

describe("salvamento", () => {
  test("espera uma pausa e envia o SHA lido", async () => {
    await open("a", ["um", "sha1"]);
    type("um d");
    await clock.advance(SAVE_AFTER_MS - 1);
    type("um dois");
    await clock.advance(SAVE_AFTER_MS - 1);
    expect(api.count("save")).toBe(0);
    await clock.advance(1);
    expect(api.args("save")).toEqual(["a", "um dois", "sha1"]);
    await api.reply("save", "sha2");
    type("um dois três");
    await clock.advance(SAVE_AFTER_MS);
    expect(api.args("save")).toEqual(["a", "um dois três", "sha2"]);
  });

  test("sem notas no disco, o SHA esperado é vazio", async () => {
    await open("a", null);
    type("primeira");
    await clock.advance(SAVE_AFTER_MS);
    expect(api.args("save")).toEqual(["a", "primeira", ""]);
  });

  test("digitar sem parar não adia além do limite", async () => {
    await open("a", null);
    for (let ms = 0; ms < SAVE_AT_MOST_MS; ms += 100) {
      expect(api.count("save")).toBe(0);
      type(`texto ${ms}`);
      await clock.advance(100);
    }
    expect(api.count("save")).toBe(1);
  });

  test("abrir e voltar ao texto original não grava nada", async () => {
    await open("a", ["um", "sha1"]);
    type("um!");
    type("um");
    await clock.advance(60_000);
    app.notes.flushAll();
    expect(api.log).not.toContain("save");
  });

  test("perder o foco salva na hora", async () => {
    await open("a", null);
    type("x");
    app.notes.flushAll();
    expect(api.count("save")).toBe(1);
  });

  test("o digitado durante um salvamento é salvo depois, um de cada vez", async () => {
    await open("a", ["", "sha0"]);
    type("um");
    app.notes.flushAll();
    type("um dois");
    app.notes.flushAll();
    await clock.advance(60_000);
    expect(api.count("save")).toBe(1);

    await api.reply("save", "sha1");
    expect(notes()?.text).toBe("um dois");
    await clock.advance(SAVE_AFTER_MS);
    expect(api.args("save")).toEqual(["a", "um dois", "sha1"]);
    await api.reply("save", "sha2");
    expect(notes()).toMatchObject({ phase: "idle", base: { markdown: "um dois", sha256: "sha2" } });
  });
});

describe("erros", () => {
  test("não descartam o texto, e o app tenta de novo com espera crescente", async () => {
    await open("a", ["", "sha0"]);
    type("importante");
    app.notes.flushAll();
    for (const wait of [2_000, 5_000, 15_000, 30_000, 30_000]) {
      await api.fail("save", DISK_ERROR);
      expect(notes()?.text).toBe("importante");
      expect(notes()?.failure?.code).toBe("storage");
      await clock.advance(wait - 1);
      expect(api.count("save")).toBe(0);
      await clock.advance(1);
      expect(api.args("save")).toEqual(["a", "importante", "sha0"]);
    }
    await api.reply("save", "sha1");
    expect(notes()).toMatchObject({ phase: "idle", failure: null, failedTimes: 0 });
  });

  test("um texto recusado não é reenviado até mudar", async () => {
    await open("a", null);
    type("enorme");
    app.notes.flushAll();
    await api.fail("save", { code: "invalid_input", message: "notas: no máximo 2 MiB" });
    await clock.advance(600_000);
    expect(api.count("save")).toBe(0);
    type("menor");
    await clock.advance(SAVE_AFTER_MS);
    expect(api.args("save")).toEqual(["a", "menor", ""]);
  });

  test("um erro depois de o arquivo ter sido gravado não vira conflito", async () => {
    await open("a", ["", "sha0"]);
    type("um");
    app.notes.flushAll();
    // Gravou no disco e falhou no índice: o SHA novo não chegou.
    await api.fail("save", DISK_ERROR);
    type("um dois");
    await clock.advance(SAVE_AFTER_MS);
    await api.fail("save", CONFLICT);
    await api.reply("detail", detail("a", ["um", "sha1"]));
    expect(api.args("save")).toEqual(["a", "um dois", "sha1"]);
  });

  /** Gravou "abcX" no disco e falhou no índice; o usuário volta ao texto de antes. */
  async function undoneAfterFailure() {
    await open("a", ["abc", "sha0"]);
    type("abcX");
    app.notes.flushAll();
    await api.fail("save", DISK_ERROR);
    type("abc");
  }

  test("desfazer depois de um erro também desfaz o que chegou ao disco", async () => {
    await undoneAfterFailure();
    expect(isUnsaved(notes()!)).toBe(true);
    await clock.advance(SAVE_AFTER_MS);
    await api.reply("detail", detail("a", ["abcX", "sha1"]));
    expect(api.args("save")).toEqual(["a", "abc", "sha1"]);
    await api.reply("save", "sha2");
    expect(isSettled(notes()!)).toBe(true);
    expect(notes()?.text).toBe("abc");
  });

  test("desfazer depois de um erro que não gravou nada só confere o disco", async () => {
    await undoneAfterFailure();
    await clock.advance(SAVE_AFTER_MS);
    await api.reply("detail", detail("a", ["abc", "sha0"]));
    expect(isSettled(notes()!)).toBe(true);
    await clock.advance(600_000);
    expect(api.count("save")).toBe(0);
  });

  test("a releitura não traz de volta o que foi desfeito", async () => {
    await undoneAfterFailure();
    await reread(["abcX", "sha1"]);
    expect(notes()?.text).toBe("abc");
    expect(api.args("save")).toEqual(["a", "abc", "sha1"]);
  });

  test("uma recusa sem mudança no disco não entra em laço", async () => {
    await open("a", ["", "sha0"]);
    type("um");
    app.notes.flushAll();
    await api.fail("save", CONFLICT);
    await api.reply("detail", detail("a", ["", "sha0"]));
    expect(api.count("save")).toBe(0);
    await clock.advance(2_000);
    expect(api.count("save")).toBe(1);
  });

  test("se a verificação do conflito falhar, o texto fica e tudo recomeça", async () => {
    await open("a", ["", "sha0"]);
    type("um");
    app.notes.flushAll();
    await api.fail("save", CONFLICT);
    await api.fail("detail", "erro do Tauri");
    expect(notes()).toMatchObject({ phase: "idle", text: "um" });
    await clock.advance(2_000);
    expect(api.args("save")).toEqual(["a", "um", "sha0"]);
  });
});

describe("conflito", () => {
  /** Outro programa gravou "de fora" enquanto "meu" ia ser salvo. */
  async function conflict() {
    await open("a", ["", "sha0"]);
    type("meu");
    app.notes.flushAll();
    type("meu, com mais texto");
    await api.fail("save", CONFLICT);
    await api.reply("detail", detail("a", ["de fora", "sha9"]));
  }

  test("nada é sobrescrito, o salvamento para e o texto fica", async () => {
    await conflict();
    expect(notes()).toMatchObject({
      phase: "conflict",
      text: "meu, com mais texto",
      theirs: { markdown: "de fora", sha256: "sha9" },
    });
    type("meu, com mais texto ainda");
    app.notes.flushAll();
    await clock.advance(600_000);
    expect(api.count("save")).toBe(0);
    expect(notes()?.text).toBe("meu, com mais texto ainda");
  });

  test("ficar com a minha grava por cima da versão vista, e só dela", async () => {
    await conflict();
    app.notes.send("a", { type: "keep_mine" });
    expect(api.args("save")).toEqual(["a", "meu, com mais texto", "sha9"]);
    // Mudou de novo antes de gravar: outro conflito, com a versão nova.
    await api.fail("save", CONFLICT);
    await api.reply("detail", detail("a", ["de fora 2", "sha10"]));
    expect(notes()).toMatchObject({
      phase: "conflict",
      text: "meu, com mais texto",
      theirs: { sha256: "sha10" },
    });
  });

  test("ficar com a do disco não grava nada", async () => {
    await conflict();
    app.notes.send("a", { type: "take_theirs" });
    await clock.advance(60_000);
    expect(api.count("save")).toBe(0);
    expect(notes()).toMatchObject({ phase: "idle", text: "de fora", base: { sha256: "sha9" } });
    type("de fora e daqui");
    await clock.advance(SAVE_AFTER_MS);
    expect(api.args("save")).toEqual(["a", "de fora e daqui", "sha9"]);
  });

  test("continua depois de trocar de sessão e voltar", async () => {
    await conflict();
    await open("b", null);
    expect(notes("a")?.phase).toBe("conflict");
    await open("a", ["de fora", "sha9"]);
    expect(notes("a")).toMatchObject({ phase: "conflict", text: "meu, com mais texto" });
  });

  test("uma releitura com texto por salvar já mostra o conflito", async () => {
    await open("a", ["", "sha0"]);
    type("meu");
    await reread(["de fora", "sha9"]);
    expect(notes()).toMatchObject({ phase: "conflict", text: "meu" });
  });

  test("se o arquivo ficar ilegível, o texto fica e nada é gravado", async () => {
    await open("a", ["", "sha0"]);
    type("meu");
    app.notes.flushAll();
    await api.fail("save", CONFLICT);
    const unreadable = { warnings: [{ file: "notes.md", message: "não é UTF-8" }] };
    await api.reply("detail", detail("a", null, unreadable));
    expect(notes()).toMatchObject({ phase: "conflict", text: "meu", theirs: null });
    app.notes.send("a", { type: "keep_mine" });
    expect(api.count("save")).toBe(0);
    app.notes.send("a", { type: "check_again" });
    await api.reply("detail", detail("a", ["", "sha0"]));
    await clock.advance(2_000);
    expect(api.args("save")).toEqual(["a", "meu", "sha0"]);
  });
});

describe("releitura do detalhe", () => {
  test("não apaga o texto por salvar", async () => {
    await open("a", ["velho", "sha0"]);
    type("novo");
    await reread(["velho", "sha0"]);
    expect(notes()?.text).toBe("novo");
  });

  test("feita antes de um salvamento, não desfaz o que ele gravou", async () => {
    await open("a", ["velho", "sha0"]);
    void app.loadDetail();
    type("novo");
    app.notes.flushAll();
    await api.reply("save", "sha1");
    await api.reply("detail", detail("a", ["velho", "sha0"]));
    expect(notes()).toMatchObject({ phase: "idle", text: "novo", base: { sha256: "sha1" } });
  });

  test("sem texto por salvar, traz o que mudou no disco", async () => {
    await open("a", ["velho", "sha0"]);
    await reread(["do Obsidian", "sha5"]);
    expect(notes()).toMatchObject({ text: "do Obsidian", base: { sha256: "sha5" } });
  });

  test("um arquivo ilegível bloqueia a edição", async () => {
    app.select("a");
    const warnings = [{ file: "notes.md", message: "não é UTF-8" }];
    await api.reply("detail", detail("a", null, { warnings }));
    type("apagaria o arquivo");
    app.notes.flushAll();
    await clock.advance(60_000);
    expect(notes()).toMatchObject({ phase: "blocked", text: "" });
    expect(api.count("save")).toBe(0);
  });
});

describe("troca de sessão", () => {
  test("salva a anterior na hora, na sessão certa", async () => {
    await open("a", ["da a", "shaA"]);
    type("da a, mudado");
    await open("b", ["da b", "shaB"]);
    expect(api.args("save")).toEqual(["a", "da a, mudado", "shaA"]);
    expect(notes("b")?.text).toBe("da b");
    await api.reply("save", "shaA2");
    expect(notes("a")).toBeUndefined();
    expect(notes("b")).toMatchObject({ text: "da b", base: { sha256: "shaB" } });
  });

  test("voltar com o salvamento pendente mostra o texto novo, não o do disco", async () => {
    await open("a", ["velho", "shaA"]);
    type("novo");
    app.select("b");
    app.select("a");
    // Lido antes de o salvamento terminar.
    await api.reply("detail", detail("a", ["velho", "shaA"]), true);
    expect(notes("a")?.text).toBe("novo");
    await api.reply("save", "shaA2");
    expect(notes("a")).toMatchObject({ text: "novo", base: { sha256: "shaA2" } });
  });

  test("uma resposta atrasada não aparece na sessão errada", async () => {
    app.select("a");
    app.select("b");
    app.select("c");
    await api.reply("detail", detail("a", ["da a", "shaA"]));
    await api.reply("detail", detail("b", ["da b", "shaB"]));
    expect(app.get().detail.value).toBeNull();
    expect(app.get().notes).toEqual({});
    await api.reply("detail", detail("c", ["da c", "shaC"]));
    expect(app.get().detail.value?.metadata.session_id).toBe("c");
    expect(Object.keys(app.get().notes)).toEqual(["c"]);
  });

  test("um erro na sessão que saiu da tela continua sendo tentado", async () => {
    await open("a", null);
    type("da a");
    await open("b", null);
    await api.fail("save", DISK_ERROR);
    expect(notes("a")?.text).toBe("da a");
    await clock.advance(2_000);
    expect(api.args("save")).toEqual(["a", "da a", ""]);
    await api.reply("save", "shaA");
    expect(notes("a")).toBeUndefined();
  });
});

describe("saída do app", () => {
  /** O app manda salvar; o relógio não anda mais. */
  async function closing() {
    void app.start();
    await clock.advance(0);
    api.listeners?.closing();
    await clock.advance(0);
  }

  test("sem nada por salvar, responde na hora", async () => {
    await closing();
    expect(api.count("settled")).toBe(1);
    api = new FakeApi();
    app = new App(api, clock);
    await open("a", ["um", "sha0"]);
    await closing();
    expect(api.count("settled")).toBe(1);
    expect(api.log).not.toContain("save");
  });

  test("salva o que ainda esperava a pausa, em todas as sessões, e só então responde", async () => {
    await open("a", ["", "shaA"]);
    type("da a");
    await open("b", null);
    await api.fail("save", DISK_ERROR);
    type("da b", "b");
    await closing();
    expect(api.args("save")).toEqual(["a", "da a", "shaA"]);
    expect(api.count("save")).toBe(2);
    await api.reply("save", "shaA2");
    expect(api.count("settled")).toBe(0);
    expect(api.args("save")).toEqual(["b", "da b", ""]);
    await api.reply("save", "shaB");
    expect(api.count("settled")).toBe(1);
  });

  test("o digitado durante um salvamento também vai, sem esperar o relógio", async () => {
    await open("a", ["", "sha0"]);
    type("um");
    app.notes.flushAll();
    type("um dois");
    await closing();
    expect(api.count("save")).toBe(1);
    await api.reply("save", "sha1");
    expect(api.count("settled")).toBe(0);
    expect(api.args("save")).toEqual(["a", "um dois", "sha1"]);
    await api.reply("save", "sha2");
    expect(api.count("settled")).toBe(1);
  });

  test("um conflito não é sobrescrito nem segura a saída", async () => {
    await open("a", ["", "sha0"]);
    type("meu");
    await closing();
    await api.fail("save", CONFLICT);
    expect(api.count("settled")).toBe(0);
    await api.reply("detail", detail("a", ["de fora", "sha9"]));
    expect(notes()).toMatchObject({ phase: "conflict", text: "meu" });
    expect(api.count("save")).toBe(0);
    expect(api.count("settled")).toBe(1);
  });

  test("o conflito com um salvamento nosso que tinha falhado se resolve antes de sair", async () => {
    await open("a", ["", "sha0"]);
    type("um");
    app.notes.flushAll();
    await api.fail("save", DISK_ERROR);
    type("um dois");
    await closing();
    await api.fail("save", CONFLICT);
    await api.reply("detail", detail("a", ["um", "sha1"]));
    expect(api.args("save")).toEqual(["a", "um dois", "sha1"]);
    await api.reply("save", "sha2");
    expect(api.count("settled")).toBe(1);
  });

  test("um disco que recusa não segura a saída", async () => {
    await open("a", ["", "sha0"]);
    type("meu");
    await closing();
    await api.fail("save", DISK_ERROR);
    expect(api.count("settled")).toBe(1);
    expect(notes()?.text).toBe("meu");
  });
});

/** Ordens ao acaso contra um disco de verdade (em memória), com outro programa escrevendo nele. */
test("em qualquer ordem, nada de fora é sobrescrito às cegas e nada digitado some", async () => {
  let seed = 7;
  const random = (n: number) => {
    seed = (seed * 48_271) % 2_147_483_647;
    return seed % n;
  };
  const ended = { saved: 0, conflict: 0 };
  for (let round = 0; round < 1_000; round += 1) {
    api = new FakeApi();
    clock = new FakeClock();
    app = new App(api, clock);
    let disk = { markdown: "", version: 0 };
    /** A versão de fora que está no disco, e se o usuário já a viu. */
    let outside: { text: string; seen: boolean } | null = null;
    let typed = "";
    let before = "";
    /** Tudo o que já esteve no disco, e o que nele veio de fora. */
    const written = new Set([""]);
    const fromOutside = new Set<string>();
    /** O que cada leitura pendente viu ao começar. */
    const early: SessionDetail[] = [];
    const sha = () => (disk.version === 0 ? "" : `v${disk.version}`);
    const read = () => detail("a", disk.version ? [disk.markdown, sha()] : null);

    const check = () => {
      const text = notes()?.text;
      if (outside && text === outside.text) outside.seen = true;
      // O campo só deixa o texto digitado depois de ele ter chegado ao disco.
      // E só para o que outro programa escreveu, nunca para um texto que o usuário já tinha trocado.
      if (text !== typed) {
        expect(written).toContain(typed);
        expect(fromOutside).toContain(text);
      }
      expect(api.count("save")).toBeLessThanOrEqual(1);
    };
    const answerSave = async () => {
      const [, markdown, expected] = api.args("save") as [string, string, string];
      if (expected !== sha()) return api.fail("save", CONFLICT);
      if (outside) expect(outside.seen).toBe(true);
      outside = null;
      written.add(markdown);
      disk = { markdown, version: disk.version + 1 };
      // Às vezes o disco grava e a resposta é um erro.
      return random(4) === 0 ? api.fail("save", DISK_ERROR) : api.reply("save", sha());
    };

    const answerDetail = async (late: boolean) => {
      const seen = early.shift();
      // Lido no começo da pergunta ou no fim dela.
      await api.reply("detail", late ? read() : seen);
    };

    await open("a", null);
    const ask = api.detail;
    api.detail = (id) => {
      early.push(read());
      return ask(id);
    };
    for (let i = 0; i < 40; i += 1) {
      const action = random(9);
      const text = notes()?.text ?? "";
      if (action <= 1 || action >= 7) {
        // Acrescenta, apaga ou desfaz.
        typed = action <= 1 ? `${text}${i};` : action === 7 ? text.slice(0, -2) : before;
        before = text;
        type(typed);
      } else if (action === 2) await clock.advance(random(3_000));
      else if (action === 3 && api.count("save")) await answerSave();
      else if (action === 4 && api.count("detail")) await answerDetail(random(2) === 0);
      else if (action === 5) void app.loadDetail();
      else if (action === 6 && random(3) === 0) {
        disk = { markdown: `fora ${i}`, version: disk.version + 1 };
        outside = { text: disk.markdown, seen: false };
        written.add(disk.markdown);
        fromOutside.add(disk.markdown);
      }
      check();
    }
    // Tudo se acalma: o texto está no disco, ou há um conflito com as duas versões à mão.
    for (let i = 0; i < 5; i += 1) {
      while (api.count("save")) await answerSave();
      while (api.count("detail")) await answerDetail(true);
      await clock.advance(30_000);
      void app.loadDetail();
      check();
    }
    const last = notes();
    if (last?.phase === "conflict") {
      ended.conflict += 1;
      expect(last).toMatchObject({ text: typed, theirs: { markdown: disk.markdown } });
    } else {
      ended.saved += 1;
      expect(last).toMatchObject({ phase: "idle", text: disk.markdown });
    }
  }
  // As duas saídas foram mesmo exercitadas.
  expect(Math.min(ended.saved, ended.conflict)).toBeGreaterThan(100);
});

describe("quebras de linha", () => {
  test("mudar uma linha não troca as quebras das outras", () => {
    const cases: [original: string, edited: string, expected: string][] = [
      ["a\nb", "a\nc", "a\nc"],
      ["a\r\nb\r\nc", "a\nB\nc", "a\r\nB\r\nc"],
      ["a\r\nb", "a\nb\nc", "a\r\nb\r\nc"],
      ["a\r\nb\nc\r\nd", "a\nb\nc\nd!", "a\r\nb\nc\r\nd!"],
      ["a\nb\r\nc", "x\na\nb\nc", "x\r\na\nb\r\nc"],
      ["a\r\nb\r\n", "", ""],
    ];
    for (const [original, edited, expected] of cases) {
      expect(restoreEol(original, edited)).toBe(expected);
      expect(restoreEol(original, normalizeEol(original))).toBe(original);
    }
  });

  test("o arquivo com \\r\\n abre limpo e é salvo com \\r\\n", async () => {
    await open("a", ["a\r\nb", "sha0"]);
    expect(notes()?.text).toBe("a\nb");
    await clock.advance(60_000);
    expect(api.count("save")).toBe(0);
    type("a\nb\nc");
    await clock.advance(SAVE_AFTER_MS);
    expect(api.args("save")).toEqual(["a", "a\r\nb\r\nc", "sha0"]);
  });
});
