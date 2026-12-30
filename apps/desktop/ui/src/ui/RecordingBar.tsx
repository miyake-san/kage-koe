import { useEffect, useState } from "react";

import { activeSession, type App, type AppState, type Core } from "../core/app";
import { clock } from "../core/text";

type Props = Pick<AppState, "core" | "asking" | "selected" | "marked"> & {
  app: Pick<
    App,
    "startRecording" | "stopRecording" | "bookmark" | "select" | "hideAll"
  >;
};

export function RecordingBar({ core, asking, selected, marked, app }: Props) {
  const [title, setTitle] = useState("");
  const phase = core.kind === "ready" ? core.state.phase : null;
  const active = activeSession(core);
  // Parado e sem pedido em curso: só o estado `idle` diz que dá para gravar de novo.
  const free = phase === "idle" && asking === null;

  return (
    <header className="bar">
      {phase === "idle" || phase === null ? (
        <form
          className="bar-main"
          onSubmit={(event) => {
            event.preventDefault();
            if (!free) return;
            void app.startRecording(title);
            setTitle("");
          }}
        >
          <button type="submit" className="primary" disabled={!free}>
            Gravar
          </button>
          <input
            type="text"
            value={title}
            maxLength={200}
            placeholder="Título (opcional)"
            aria-label="Título da gravação, opcional"
            disabled={!free}
            onChange={(event) => setTitle(event.target.value)}
          />
          <span className="quiet" role="status">
            {idleText(core, asking)}
          </span>
        </form>
      ) : (
        <div className="bar-main">
          <button
            type="button"
            className="stop"
            disabled={phase === "stopping" || asking === "stop"}
            onClick={() => void app.stopRecording()}
          >
            Parar
          </button>
          <button
            type="button"
            disabled={phase !== "recording"}
            onClick={() => void app.bookmark()}
          >
            Marcar
          </button>
          <span className="live" role="status">
            {phase === "starting" && "Iniciando…"}
            {phase === "recording" && "Gravando"}
            {phase === "stopping" && "Salvando a gravação…"}
          </span>
          {core.kind === "ready" && core.state.phase === "recording" && (
            <>
              <Elapsed since={core.state.started_at} />
              {!core.state.transcribing && <span className="quiet">só áudio</span>}
            </>
          )}
          <span className="quiet" role="status">
            {marked && marked.session === active && `Marcado em ${clock(marked.ms)}`}
          </span>
          {active !== null && active !== selected && phase === "recording" && (
            <button type="button" className="link" onClick={() => app.select(active)}>
              Ver a gravação
            </button>
          )}
        </div>
      )}
      <button
        type="button"
        className="link"
        title="Esconde todas as janelas. A gravação continua."
        onClick={() => app.hideAll()}
      >
        Esconder tudo <kbd>⌘⇧H</kbd>
      </button>
    </header>
  );
}

function idleText(core: Core, asking: AppState["asking"]): string {
  if (core.kind === "opening") return "Abrindo as gravações…";
  if (core.kind === "unavailable") return "Não dá para gravar";
  return asking === "start" ? "Iniciando…" : "";
}

function Elapsed({ since }: { since: string }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, []);
  return (
    <time className="elapsed" aria-label="Tempo de gravação">
      {clock(now - new Date(since).getTime())}
    </time>
  );
}
