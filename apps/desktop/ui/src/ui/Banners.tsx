import { activeSession, type App, type AppState } from "../core/app";
import { sessionTitle } from "../core/text";
import type { Permissions } from "../ipc/types";

type Props = Pick<
  AppState,
  "core" | "permissions" | "live" | "recordingFailure" | "notes" | "selected" | "list"
> & {
  app: Pick<App, "dismissNotices" | "select">;
};

/** O que precisa de atenção, abaixo da barra: permissões, avisos da gravação e notas pendentes. */
export function Banners(props: Props) {
  const { core, permissions, live, recordingFailure, notes, selected, list, app } = props;
  // A gravação em curso ou a última que houve.
  const recording = activeSession(core) ?? Object.keys(live).at(-1) ?? null;
  const notices = recording === null ? [] : (live[recording]?.notices ?? []);
  const missing = permissions ? missingPermissions(permissions) : [];
  const stuck = Object.entries(notes).filter(
    ([id, n]) => id !== selected && (n.phase === "conflict" || n.failure !== null),
  );

  return (
    <div className="banners">
      {core.kind === "unavailable" && (
        <p className="banner error" role="alert">
          {core.failure.text}
        </p>
      )}
      {recordingFailure && (
        <p className="banner error" role="alert">
          {recordingFailure.text}
        </p>
      )}
      {stuck.map(([id]) => {
        const session = list.items.find((s) => s.session_id === id);
        return (
          <div className="banner error" role="alert" key={id}>
            <p>
              Há notas por salvar em{" "}
              <bdi>{session ? sessionTitle(session.title) : "outra sessão"}</bdi>.
            </p>
            <button type="button" onClick={() => app.select(id)}>
              Abrir
            </button>
          </div>
        );
      })}
      {recording !== null && notices.length > 0 && (
        <div className="banner warning" role="status">
          <ul>
            {notices.map((notice) => (
              <li key={notice.key} dir="auto">
                {notice.text}
              </li>
            ))}
          </ul>
          <button type="button" onClick={() => app.dismissNotices(recording)}>
            Dispensar
          </button>
        </div>
      )}
      {missing.map((text) => (
        <p className="banner" key={text}>
          {text}
        </p>
      ))}
    </div>
  );
}

/** A janela só informa; quem pede é o menu da barra ou o próprio macOS. */
export function missingPermissions({ microphone, speech_recognition }: Permissions): string[] {
  const texts: string[] = [];
  if (microphone === "not_determined") {
    texts.push("O macOS vai pedir o microfone na primeira gravação.");
  } else if (microphone === "denied" || microphone === "restricted") {
    texts.push("Sem acesso ao microfone. O ícone do KageKoe na barra de menus diz onde liberar.");
  }
  if (speech_recognition === "not_determined") {
    texts.push(
      "Para transcrever, clique no ícone do KageKoe na barra de menus e escolha “Permitir reconhecimento de fala…”.",
    );
  } else if (speech_recognition === "denied" || speech_recognition === "restricted") {
    texts.push(
      "Sem reconhecimento de fala, só o áudio é gravado. O ícone do KageKoe na barra de menus diz onde liberar.",
    );
  }
  return texts;
}
