import type { Api } from "../ipc/api";
import type { SessionDetail, SessionId } from "../ipc/types";
import type { Clock } from "./clock";
import { toFailure } from "./errors";
import {
  dueAt,
  isSettled,
  isUnsaved,
  NO_FILE,
  openNotes,
  step,
  type Found,
  type Notes,
  type NotesEffect,
  type NotesEvent,
} from "./notes";

type NotesById = Readonly<Record<SessionId, Notes>>;

export function notesIn(detail: SessionDetail): Found {
  if (detail.warnings.some((w) => w.file === "notes.md")) return null;
  return detail.notes ?? NO_FILE;
}

/**
 * Executa a máquina de `notes.ts`, uma por sessão. As de uma sessão que saiu da tela ficam aqui até
 * não haver mais nada por salvar.
 */
export class NotesKeeper {
  private notes: NotesById = {};
  private open: SessionId | null = null;
  private readonly timers = new Map<SessionId, () => void>();
  private finished: (() => void) | null = null;

  constructor(
    private readonly api: Pick<Api, "saveNotes" | "detail">,
    private readonly clock: Clock,
    private readonly onChange: (notes: NotesById) => void,
  ) {}

  /** A sessão na tela mudou: o texto da anterior é salvo já. */
  show(id: SessionId | null): void {
    const previous = this.open;
    if (previous === id) return;
    this.open = id;
    if (previous !== null) {
      this.send(previous, { type: "flush" });
      this.forgetIfSettled(previous);
    }
  }

  /** Peça antes de ler o detalhe e devolva em `loaded`. */
  epoch(id: SessionId): number {
    return this.notes[id]?.epoch ?? 0;
  }

  loaded(id: SessionId, found: Found, epoch: number): void {
    if (this.notes[id]) this.send(id, { type: "loaded", found, epoch });
    else this.put(id, openNotes(found));
  }

  send(id: SessionId, event: NotesEvent): void {
    const notes = this.notes[id];
    if (!notes) return;
    const [next, effect] = step(notes, event, this.clock.now());
    this.put(id, next);
    if (effect) this.run(id, effect);
    this.pushOut();
  }

  flushAll(): void {
    for (const id of Object.keys(this.notes)) this.send(id, { type: "flush" });
  }

  /**
   * O app vai sair: salva tudo já, também o que for digitado durante um salvamento, e termina quando
   * só restar o que não adianta repetir agora (um conflito, ou um texto que o disco recusou).
   */
  finish(): Promise<void> {
    return new Promise((resolve) => {
      // Primeiro uma tentativa para cada sessão, mesmo as que tinham falhado.
      this.flushAll();
      this.finished = resolve;
      this.pushOut();
    });
  }

  private pushOut(): void {
    if (!this.finished) return;
    const all = Object.entries(this.notes);
    const next = all.find(([, n]) => n.phase === "idle" && isUnsaved(n) && n.failure === null);
    if (next) return this.send(next[0], { type: "flush" });
    if (all.some(([, n]) => n.phase === "saving" || n.phase === "checking")) return;
    this.finished();
    this.finished = null;
  }

  private put(id: SessionId, notes: Notes): void {
    if (this.notes[id] !== notes) {
      this.notes = { ...this.notes, [id]: notes };
      this.onChange(this.notes);
    }
    this.timers.get(id)?.();
    this.timers.delete(id);
    const due = dueAt(notes);
    if (due !== null) {
      const wait = Math.max(0, due - this.clock.now());
      this.timers.set(id, this.clock.after(wait, () => this.send(id, { type: "flush" })));
    }
    this.forgetIfSettled(id);
  }

  private forgetIfSettled(id: SessionId): void {
    const notes = this.notes[id];
    if (id === this.open || !notes || !isSettled(notes)) return;
    const { [id]: _, ...rest } = this.notes;
    this.notes = rest;
    this.onChange(rest);
  }

  private run(id: SessionId, effect: NotesEffect): void {
    if (effect.type === "save") {
      this.api.saveNotes(id, effect.markdown, effect.expectedSha).then(
        (sha256) => this.send(id, { type: "saved", sha256 }),
        (error: unknown) => this.send(id, { type: "save_failed", failure: toFailure(error) }),
      );
    } else {
      this.api.detail(id).then(
        (detail) => this.send(id, { type: "checked", found: notesIn(detail) }),
        (error: unknown) => this.send(id, { type: "check_failed", failure: toFailure(error) }),
      );
    }
  }
}
