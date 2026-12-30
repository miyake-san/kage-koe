// O salvamento das notas de uma sessão, como máquina de estados pura: sem relógio, sem IPC.
//
//   idle ──(por salvar, na hora)──▶ saving ──ok──▶ idle
//    ▲                                │ conflito
//    │                                ▼
//    ├──(era nosso, ou nada mudou)─ checking ──(texto de outro)──▶ conflict ──(escolha)──▶ idle
//    │
//   blocked: o arquivo existe e não pôde ser lido; não dá para editar
//
// Nada sobrescreve o que outro programa escreveu: todo salvamento leva o SHA do que foi lido, e o
// texto digitado só some se o usuário escolher a versão do disco.

import type { Failure } from "./errors";
import { normalizeEol, restoreEol } from "./eol";

/** Espera depois da última tecla. */
export const SAVE_AFTER_MS = 500;
/** Espera máxima enquanto se digita sem parar: é o que pode se perder se o app sair. */
export const SAVE_AT_MOST_MS = 2_000;
const RETRY_MS = [2_000, 5_000, 15_000, 30_000];
/** Recusas dadas antes de tocar no arquivo. */
const NOT_WRITTEN: ReadonlySet<Failure["code"]> = new Set<Failure["code"]>([
  "invalid_input",
  "not_found",
  "not_ready",
  "unavailable",
  "closing",
]);

/** As notas como estão no disco. `sha256` vazio = não há arquivo. */
export interface Disk {
  markdown: string;
  sha256: string;
}

export const NO_FILE: Disk = { markdown: "", sha256: "" };

export interface Notes {
  /** O que está no campo, sempre com `\n`. */
  text: string;
  /** A última versão do disco que este texto leva em conta. */
  base: Disk;
  phase: "idle" | "saving" | "checking" | "conflict" | "blocked";
  /** O que foi enviado e ainda não teve resposta. */
  sending: string | null;
  /** O que foi enviado e falhou: pode ter chegado ao disco mesmo assim. */
  unsure: string | null;
  failure: Failure | null;
  failedTimes: number;
  retryAt: number | null;
  /** A primeira e a última tecla desde o último envio. */
  waitingSince: number | null;
  editedAt: number;
  /** Em `conflict`, a versão do disco; `null` = existe, mas não pôde ser lida. */
  theirs: Disk | null;
  /** Muda a cada envio e resposta. Uma leitura feita antes disso está velha. */
  epoch: number;
}

/** O que uma leitura encontrou; `null` = o arquivo existe e não pôde ser lido. */
export type Found = Disk | null;

export type NotesEvent =
  | { type: "loaded"; found: Found; epoch: number }
  | { type: "edited"; text: string }
  /** Salvar já: a hora chegou, o campo perdeu o foco, a sessão mudou ou o usuário pediu. */
  | { type: "flush" }
  | { type: "saved"; sha256: string }
  | { type: "save_failed"; failure: Failure }
  | { type: "checked"; found: Found }
  | { type: "check_failed"; failure: Failure }
  | { type: "keep_mine" }
  | { type: "take_theirs" }
  | { type: "check_again" };

export type NotesEffect = { type: "save"; markdown: string; expectedSha: string } | { type: "read" };

export type Step = [Notes, NotesEffect | null];

export function openNotes(found: Found): Notes {
  const base = found ?? NO_FILE;
  return {
    text: normalizeEol(base.markdown),
    base,
    phase: found ? "idle" : "blocked",
    sending: null,
    unsure: null,
    failure: null,
    failedTimes: 0,
    retryAt: null,
    waitingSince: null,
    editedAt: 0,
    theirs: null,
    epoch: 0,
  };
}

/**
 * O texto pode não ser o do disco. Um envio que falhou conta: ele pode ter chegado lá, e então voltar
 * ao texto de antes também é uma mudança a salvar.
 */
export function isUnsaved(notes: Notes): boolean {
  return notes.phase !== "blocked" && (notes.unsure !== null || isEdited(notes));
}

function isEdited(notes: Notes): boolean {
  return notes.text !== normalizeEol(notes.base.markdown);
}

/** Nada pendente: dá para esquecer e reler do disco depois. */
export function isSettled(notes: Notes): boolean {
  return !isUnsaved(notes) && (notes.phase === "idle" || notes.phase === "blocked");
}

/** Quando salvar sozinho; `null` = só se algo mudar. */
export function dueAt(notes: Notes): number | null {
  if (notes.phase !== "idle" || !isUnsaved(notes)) return null;
  if (notes.waitingSince === null) return notes.retryAt;
  return Math.min(notes.editedAt + SAVE_AFTER_MS, notes.waitingSince + SAVE_AT_MOST_MS);
}

export function step(notes: Notes, event: NotesEvent, now: number): Step {
  switch (event.type) {
    case "loaded": {
      // Feita antes ou durante um salvamento, a leitura pode trazer a versão que ele trocou.
      const stale = event.epoch !== notes.epoch;
      if (stale || notes.phase === "saving" || notes.phase === "checking") return [notes, null];
      return reconcile(notes, event.found, now);
    }
    case "edited":
      if (notes.phase === "blocked" || event.text === notes.text) return [notes, null];
      return [
        {
          ...notes,
          text: event.text,
          editedAt: now,
          waitingSince: (isUnsaved(notes) ? notes.waitingSince : null) ?? now,
        },
        null,
      ];
    case "flush":
      return save(notes);
    case "saved": {
      if (notes.phase !== "saving" || notes.sending === null) return [notes, null];
      return [
        {
          ...notes,
          base: { markdown: notes.sending, sha256: event.sha256 },
          ...answered(notes),
          unsure: null,
          failure: null,
          failedTimes: 0,
          retryAt: null,
        },
        null,
      ];
    }
    case "save_failed": {
      if (notes.phase !== "saving") return [notes, null];
      if (event.failure.code === "conflict") {
        return [{ ...notes, ...answered(notes), phase: "checking" }, { type: "read" }];
      }
      const refused = NOT_WRITTEN.has(event.failure.code);
      const unsure = refused ? notes.unsure : notes.sending;
      return [failed({ ...notes, unsure }, event.failure, now), null];
    }
    case "checked":
      if (notes.phase !== "checking") return [notes, null];
      return reconcile(notes, event.found, now);
    case "check_failed":
      if (notes.phase !== "checking") return [notes, null];
      return [failed(notes, event.failure, now), null];
    case "keep_mine":
      if (notes.phase !== "conflict" || !notes.theirs) return [notes, null];
      return save({ ...calm(notes), base: notes.theirs });
    case "take_theirs":
      if (notes.phase !== "conflict") return [notes, null];
      return [{ ...openNotes(notes.theirs), epoch: notes.epoch + 1 }, null];
    case "check_again":
      if (notes.phase !== "conflict") return [notes, null];
      return [{ ...notes, phase: "checking" }, { type: "read" }];
  }
}

function save(notes: Notes): Step {
  if (notes.phase !== "idle" || !isUnsaved(notes)) return [notes, null];
  if (!isEdited(notes)) {
    // Falta saber se o envio que falhou chegou ao disco. Reenviar às cegas poderia criar um arquivo.
    return [{ ...notes, phase: "checking", waitingSince: null, retryAt: null }, { type: "read" }];
  }
  const markdown = restoreEol(notes.base.markdown, notes.text);
  return [
    {
      ...notes,
      phase: "saving",
      sending: markdown,
      waitingSince: null,
      retryAt: null,
      epoch: notes.epoch + 1,
    },
    { type: "save", markdown, expectedSha: notes.base.sha256 },
  ];
}

/** Junta o que está no disco com o que está no campo. */
function reconcile(notes: Notes, found: Found, now: number): Step {
  const checking = notes.phase === "checking";
  const changed = found?.sha256 !== notes.base.sha256;
  // O salvamento que deu erro tinha chegado ao disco: não há mudança de ninguém ali.
  const ours = found !== null && changed && found.markdown === notes.unsure;
  if (!isEdited(notes) && !ours) {
    // Sem texto próprio: vale o disco. O mesmo conteúdo mantém o objeto, para a tela não piscar.
    const same = !changed && notes.phase === "idle" && notes.unsure === null;
    return [same ? notes : { ...openNotes(found), epoch: notes.epoch }, null];
  }
  if (found === null) return [{ ...notes, phase: "conflict", theirs: null }, null];
  if (!changed) {
    if (!checking) return [{ ...notes, phase: "idle", theirs: null }, null];
    // O salvamento foi recusado, mas nada mudou: insistir na hora poderia não ter fim.
    const failure: Failure = { code: "conflict", text: "As notas ainda não foram salvas." };
    return [failed(notes, failure, now), null];
  }
  if (normalizeEol(found.markdown) === notes.text) {
    return [{ ...calm(notes), base: found, waitingSince: null }, null];
  }
  if (ours) return save({ ...calm(notes), base: found });
  return [{ ...notes, phase: "conflict", theirs: found }, null];
}

/** O envio teve resposta. */
function answered(notes: Notes): Pick<Notes, "phase" | "sending" | "epoch"> {
  return { phase: "idle", sending: null, epoch: notes.epoch + 1 };
}

function calm(notes: Notes): Notes {
  return {
    ...notes,
    phase: "idle",
    theirs: null,
    unsure: null,
    failure: null,
    failedTimes: 0,
    retryAt: null,
  };
}

function failed(notes: Notes, failure: Failure, now: number): Notes {
  // Repetir o mesmo texto recusado, ou numa sessão que sumiu, daria no mesmo.
  const hopeless = failure.code === "invalid_input" || failure.code === "not_found";
  const wait = RETRY_MS[Math.min(notes.failedTimes, RETRY_MS.length - 1)] ?? 0;
  return {
    ...notes,
    ...answered(notes),
    failure,
    failedTimes: notes.failedTimes + 1,
    retryAt: hopeless ? null : now + wait,
  };
}
