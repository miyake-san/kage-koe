import { describe, expect, test } from "vitest";

import { toFailure } from "../src/core/errors";
import {
  addNotices,
  dismissNotices,
  mergeBookmarks,
  onLiveEvent,
  type LiveById,
} from "../src/core/live";
import { clock, coreMessage, duration, hidePaths, highlight, speaker, when } from "../src/core/text";
import {
  activeSegment,
  isUserScroll,
  latestEnds,
  liveEnd,
  mergeSegments,
  reuseSegments,
  segmentNear,
} from "../src/core/transcript";
import { ERROR_CODES, type KnownCoreEvent } from "../src/ipc/types";
import { segment } from "./support";

describe("segmento ativo", () => {
  // O da reunião fala de 0 a 10 s; o do mic, duas frases curtas por cima.
  const segments = [
    segment(0, "longa", { end_ms: 10_000, channel: "SystemAudio" }),
    segment(2_000, "curta", { end_ms: 3_000 }),
    segment(5_000, "outra", { end_ms: 6_000 }),
    segment(20_000, "depois", { end_ms: 21_000 }),
  ];
  const ends = latestEnds(segments);
  const at = (ms: number) => activeSegment(segments, ends, ms);

  test("é o que começou por último entre os que ainda falam", () => {
    expect([0, 2_500, 3_000, 5_500, 9_999].map(at)).toEqual([0, 1, 0, 2, 0]);
  });

  test("não há nenhum no silêncio, antes do começo nem depois do fim", () => {
    expect([10_000, 15_000, 21_000].map(at)).toEqual([-1, -1, -1]);
    expect(activeSegment([], [], 0)).toBe(-1);
    expect(activeSegment([segment(1_000, "x")], [2_000], 0)).toBe(-1);
  });

  test("um marcador no silêncio mostra a frase seguinte", () => {
    expect([2_500, 15_000, 60_000].map((ms) => segmentNear(segments, ends, ms))).toEqual([1, 3, 3]);
    expect(segmentNear([], [], 0)).toBe(-1);
  });
});

describe("finais ao vivo", () => {
  test("entram em ordem de tempo, sem repetir os do detalhe", () => {
    const saved = [segment(0, "a"), segment(4_000, "c")];
    const live = [segment(4_000, "c"), segment(2_000, "b"), segment(2_000, "b")];
    expect(mergeSegments(saved, live).map((s) => s.text)).toEqual(["a", "b", "c"]);
    expect(mergeSegments(saved, [segment(0, "a")])).toBe(saved);
  });

  test("os dois canais no mesmo instante são duas frases", () => {
    const live = [segment(0, "sim"), segment(0, "sim", { channel: "SystemAudio" })];
    expect(mergeSegments([], live)).toHaveLength(2);
  });

  test("a releitura mantém os objetos iguais", () => {
    const old = [segment(0, "a"), segment(1_000, "b")];
    expect(reuseSegments(old, structuredClone(old))).toBe(old);
    const read = reuseSegments(old, [...structuredClone(old), segment(2_000, "c")]);
    expect(read).toHaveLength(3);
    expect(read[0]).toBe(old[0]);
    const renamed = reuseSegments(old, [segment(0, "a", { speaker_id: "s1" }), segment(1_000, "b")]);
    expect(renamed[0]?.speaker_id).toBe("s1");
  });
});

describe("eventos da sessão", () => {
  const run = (...events: KnownCoreEvent[]) =>
    events.reduce<LiveById>((all, event) => onLiveEvent(all, event), {})["a"];
  const partial = (text: string): KnownCoreEvent => ({
    type: "transcript_partial",
    session_id: "a",
    channel: "LocalMic",
    text,
  });
  const silent: KnownCoreEvent = {
    type: "audio_silence_warning",
    session_id: "a",
    channel: "LocalMic",
    message: "zeros",
  };

  test("o final e o parcial vazio apagam só a legenda do canal", () => {
    const other: KnownCoreEvent = { ...partial("de lá"), channel: "SystemAudio" } as KnownCoreEvent;
    const final: KnownCoreEvent = { type: "transcript_segment_ready", segment: segment(0, "bom dia") };
    expect(run(other, partial("bom d"), final)?.partials).toEqual({
      LocalMic: "",
      SystemAudio: "de lá",
    });
    expect(run(other, partial("bom d"), partial(""))?.partials.LocalMic).toBe("");
  });

  test("o aviso de silêncio some quando o canal volta a falar", () => {
    expect(run(silent)?.notices).toHaveLength(1);
    expect(run(silent, partial(""))?.notices).toHaveLength(1);
    expect(run(silent, partial("oi"))?.notices).toHaveLength(0);
  });

  test("avisos não se repetem, não crescem sem fim nem trazem caminhos", () => {
    const warn = (message: string): KnownCoreEvent => ({
      type: "session_warning",
      session_id: "a",
      message,
    });
    expect(run(warn("x"), warn("y"), warn("x"))?.notices.map((n) => n.text)).toEqual(["Y", "X"]);
    const many = Array.from({ length: 20 }, (_, i) => warn(`${i}`));
    expect(run(...many)?.notices).toHaveLength(5);
    const failed = run({ type: "session_failed", session_id: "a", reason: "/Users/ana/x.part" });
    expect(JSON.stringify(failed)).not.toContain("/Users");
    const all = addNotices({}, "a", ["fim"]);
    expect(dismissNotices(all, "a")["a"]?.notices).toEqual([]);
  });

  test("só as últimas sessões são lembradas", () => {
    const all = ["a", "b", "c", "d"].reduce<LiveById>(
      (live, id) => onLiveEvent(live, { type: "session_completed", session_id: id }),
      {},
    );
    expect(Object.keys(all)).toEqual(["b", "c", "d"]);
  });

  test("um marcador que já está no detalhe não aparece duas vezes", () => {
    const at = (timestamp_ms: number) => ({ timestamp_ms, label: null });
    expect(mergeBookmarks([at(5), at(9)], [at(9), at(7)])).toEqual([at(5), at(7), at(9)]);
  });
});

describe("erros", () => {
  test("cada código tem texto próprio", () => {
    const texts = ERROR_CODES.map((code) => toFailure({ code, message: "" }).text);
    expect(new Set(texts).size).toBe(ERROR_CODES.length);
    expect(texts).not.toContain(toFailure(null).text);
  });

  test("um código novo, uma string do Tauri e qualquer outra coisa têm texto genérico", () => {
    const generic = toFailure(undefined);
    expect(generic.code).toBeNull();
    for (const error of [
      { code: "novo", message: "/Users/ana" },
      "invalid args `session_id` for command `stop_recording`",
      new Error("x"),
      42,
    ]) {
      expect(toFailure(error)).toEqual(generic);
    }
  });
});

describe("textos", () => {
  test("caminhos absolutos somem, o resto fica", () => {
    for (const [text, expected] of [
      ["não abriu /Users/ana/Meetings/2026_demissao/a.wav", "não abriu um arquivo"],
      ["em /Users/ana/Library/Application Support/x/c.toml: negado", "em um arquivo: negado"],
      ["\"/tmp/a.wav\"", "\"um arquivo\""],
      ["mic e/ou sistema, 3 / 4", "mic e/ou sistema, 3 / 4"],
    ] as const) {
      expect(hidePaths(text)).toBe(expected);
    }
    // Os casos de `hiding_paths_keeps_the_rest_of_the_message`, em `error.rs`: cru e já trocado.
    for (const [raw, hidden] of [
      ["está em /a/b/c.part (depois de 30 s)", "está em <caminho> (depois de 30 s)"],
      ["em /Users/ana/Application Support/x/c.toml: negado", "em <caminho>: negado"],
      ["\"/tmp/a b.wav\"", "\"<caminho> b.wav\""],
      ["/só/isto", "<caminho>"],
    ] as const) {
      expect(hidePaths(hidden)).not.toContain("<caminho>");
      expect(hidePaths(raw)).toBe(hidePaths(hidden));
    }
    const failure = toFailure({ code: "start_failed", message: "sem acesso a <caminho>" });
    expect(failure.text).toContain("sem acesso a um arquivo");
    expect(coreMessage("transcrição (SystemAudio): erro\nem /a/b")).toBe(
      "Transcrição (áudio da reunião): erro em um arquivo",
    );
    expect(coreMessage("x".repeat(500))).toHaveLength(240);
  });

  test("tempos e datas", () => {
    expect([0, 65_999, 3_723_000].map(clock)).toEqual(["00:00", "01:05", "1:02:03"]);
    expect([45_000, 720_000, 3_900_000, 3_599_000].map(duration)).toEqual([
      "45 s",
      "12 min",
      "1 h 05 min",
      "1 h 00 min",
    ]);
    const now = new Date(2026, 11, 30, 10, 0);
    const at = (...parts: [number, number, number, number, number]) =>
      when(new Date(...parts).toISOString(), now);
    expect(at(2026, 11, 30, 9, 5)).toBe("hoje, 09:05");
    expect(at(2026, 11, 29, 23, 59)).toBe("ontem, 23:59");
    expect(at(2026, 2, 12, 16, 0)).toMatch(/^12 de mar\.?, 16:00$/);
    expect(at(2025, 11, 30, 10, 0)).toContain("2025");
    expect(when("lixo", now)).toBe("data desconhecida");
  });

  test("só o termo buscado é destacado; colchetes do texto ficam", () => {
    expect(highlight("…a [Reunião] de [ontem] e [risos]…", "reuniao ONT")).toEqual([
      { text: "…a ", hit: false },
      { text: "Reunião", hit: true },
      { text: " de ", hit: false },
      { text: "ontem", hit: true },
      { text: " e [risos]…", hit: false },
    ]);
    expect(highlight("[[ata]] <b>x</b>", "ata")).toEqual([
      { text: "[", hit: false },
      { text: "ata", hit: true },
      { text: "] <b>x</b>", hit: false },
    ]);
  });

  test("quem fala", () => {
    const names = { s1: "Bia" };
    expect(speaker({ channel: "SystemAudio", speaker_id: "s1" }, names)).toBe("Bia");
    expect(speaker({ channel: "SystemAudio", speaker_id: "s2" }, names)).toBe("Reunião");
    expect(speaker({ channel: "LocalMic", speaker_id: null }, names)).toBe("Você");
  });
});

test("o fim da transcrição ao vivo cresce com cada palavra, não só com cada frase", () => {
  const ends = [
    liveEnd(1, {}),
    liveEnd(1, { LocalMic: "bom" }),
    liveEnd(1, { LocalMic: "bom dia" }),
    liveEnd(1, { SystemAudio: "bom dia" }),
    liveEnd(2, { SystemAudio: "bom dia" }),
  ];
  expect(new Set(ends).size).toBe(ends.length);
  expect(liveEnd(1, { LocalMic: "bom" })).toBe(ends[1]);
});

test("a rolagem logo depois da nossa não é do usuário", () => {
  expect(isUserScroll(1_100, 1_000)).toBe(false);
  expect(isUserScroll(2_000, 1_000)).toBe(true);
});
