import { useId } from "react";

import { isUnsaved, type Notes, type NotesEvent } from "../core/notes";

interface Props {
  notes: Notes;
  send: (event: NotesEvent) => void;
}

export function NotesPanel({ notes, send }: Props) {
  const field = useId();
  const blocked = notes.phase === "blocked";
  return (
    <section className="notes" aria-labelledby={`${field}-title`}>
      <div className="section-head">
        <h2 id={`${field}-title`}>
          <label htmlFor={field}>Notas</label>
        </h2>
        <span className={notes.failure ? "quiet failed" : "quiet"} role="status">
          {statusText(notes)}
        </span>
      </div>
      {notes.failure && notes.phase === "idle" && isUnsaved(notes) && (
        <div className="banner error" role="alert">
          <p>
            {notes.failure.text} O seu texto continua aqui
            {notes.retryAt === null ? "." : " e o app vai tentar de novo."}
          </p>
          <button type="button" onClick={() => send({ type: "flush" })}>
            Salvar agora
          </button>
        </div>
      )}
      {notes.phase === "conflict" && <Conflict notes={notes} send={send} />}
      {blocked ? (
        <p className="banner warning">
          O arquivo de notas desta sessão existe, mas não pôde ser lido. Para não apagá-lo, a edição
          fica bloqueada.
        </p>
      ) : (
        <textarea
          id={field}
          className="notes-field"
          value={notes.text}
          dir="auto"
          spellCheck
          placeholder="Escreva em Markdown. As notas são salvas sozinhas."
          onChange={(event) => send({ type: "edited", text: event.target.value })}
          onBlur={() => send({ type: "flush" })}
        />
      )}
    </section>
  );
}

function Conflict({ notes, send }: Props) {
  const theirs = notes.theirs;
  if (!theirs) {
    return (
      <div className="conflict" role="alert">
        <p>
          O arquivo de notas não pode mais ser lido, e nada foi gravado por cima dele. O seu texto está
          abaixo: copie-o antes de descartar.
        </p>
        <div className="actions">
          <button type="button" onClick={() => send({ type: "check_again" })}>
            Verificar de novo
          </button>
          <button type="button" onClick={() => send({ type: "take_theirs" })}>
            Descartar o meu texto
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className="conflict" role="alert">
      <p>
        As notas mudaram fora do KageKoe. Nada foi sobrescrito, e o salvamento parou até você escolher.
      </p>
      <h3>No disco</h3>
      <div className="theirs" tabIndex={0} dir="auto" role="group" aria-label="Versão do disco">
        {theirs.markdown || (theirs.sha256 ? "(vazio)" : "(o arquivo foi apagado)")}
      </div>
      <div className="actions">
        <button
          type="button"
          title="Descarta o que está no campo"
          onClick={() => send({ type: "take_theirs" })}
        >
          Ficar com a do disco
        </button>
        <button
          type="button"
          title="Substitui o que está no disco"
          onClick={() => send({ type: "keep_mine" })}
        >
          Ficar com a minha
        </button>
      </div>
      <h3>A sua versão</h3>
    </div>
  );
}

export function statusText(notes: Notes): string {
  switch (notes.phase) {
    case "blocked":
      return "Bloqueadas";
    case "conflict":
      return "Não salvas";
    case "saving":
    case "checking":
      return "Salvando…";
    case "idle":
      if (!isUnsaved(notes)) return notes.base.sha256 ? "Salvas" : "";
      return notes.failure ? "Não salvas" : "Salvando…";
  }
}
