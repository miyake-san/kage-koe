import { useCallback, useSyncExternalStore } from "react";

import { activeSession, type App } from "../core/app";
import type { NotesEvent } from "../core/notes";
import { Banners } from "./Banners";
import { RecordingBar } from "./RecordingBar";
import { SessionView } from "./SessionView";
import { Sidebar } from "./Sidebar";

export function Main({ app, audioUrl }: { app: App; audioUrl: (path: string) => string }) {
  const state = useSyncExternalStore(app.subscribe, app.get, app.get);
  const { selected } = state;
  const sendNotes = useCallback(
    (event: NotesEvent) => {
      if (selected !== null) app.notes.send(selected, event);
    },
    [app, selected],
  );
  return (
    <>
      <RecordingBar {...state} app={app} />
      <Banners {...state} app={app} />
      <div className="body">
        <Sidebar
          core={state.core}
          list={state.list}
          search={state.search}
          selected={selected}
          app={app}
        />
        {selected === null ? (
          <main className="session">
            <p className="empty">Escolha uma sessão para ver a transcrição e as notas.</p>
          </main>
        ) : (
          <SessionView
            key={selected}
            detail={state.detail}
            live={state.live[selected]}
            recording={activeSession(state.core) === selected}
            notes={state.notes[selected]}
            cue={state.cue}
            audioUrl={audioUrl}
            sendNotes={sendNotes}
            retry={() => void app.loadDetail()}
          />
        )}
      </div>
    </>
  );
}
