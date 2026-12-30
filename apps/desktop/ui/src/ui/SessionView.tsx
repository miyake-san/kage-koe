import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import type { Cue, DetailState } from "../core/app";
import { mergeBookmarks, NOTHING_LIVE, type Live } from "../core/live";
import type { Notes, NotesEvent } from "../core/notes";
import { clock, duration, sessionTitle, statusLabel, when } from "../core/text";
import { activeSegment, latestEnds, mergeSegments, segmentNear } from "../core/transcript";
import type { DetailWarning, SessionDetail } from "../ipc/types";
import { NotesPanel } from "./NotesPanel";
import { Player, type PlayerHandle } from "./Player";
import { Transcript } from "./Transcript";

interface Props {
  detail: DetailState;
  live: Live | undefined;
  /** É a sessão que está sendo gravada agora. */
  recording: boolean;
  notes: Notes | undefined;
  cue: Cue | null;
  audioUrl: (path: string) => string;
  sendNotes: (event: NotesEvent) => void;
  retry: () => void;
}

/** Uma sessão aberta. Quem a usa troca a `key` com a sessão: nada daqui passa de uma para outra. */
export function SessionView(props: Props) {
  const { detail, notes, sendNotes, retry } = props;
  const failure = detail.failure && (
    <div className="banner error" role="alert">
      <p>
        {detail.value ? "A sessão não foi atualizada." : "A sessão não abriu."} {detail.failure.text}
      </p>
      <button type="button" onClick={retry}>
        Tentar de novo
      </button>
    </div>
  );
  // O texto por salvar continua ao alcance mesmo se a sessão não abrir mais.
  const panel = notes && <NotesPanel notes={notes} send={sendNotes} />;
  if (!detail.value) {
    return (
      <main className="session">
        {failure ?? (
          <p className="empty" role="status">
            Abrindo a sessão…
          </p>
        )}
        {failure && panel}
      </main>
    );
  }
  return (
    <main className="session">
      {failure}
      <Opened {...props} value={detail.value} panel={panel} />
    </main>
  );
}

type OpenedProps = Props & { value: SessionDetail; panel: React.ReactNode };

function Opened({ value, live = NOTHING_LIVE, recording, cue, audioUrl, panel }: OpenedProps) {
  const { metadata } = value;
  const player = useRef<PlayerHandle>(null);
  const [active, setActive] = useState(-1);
  const [brokenAudio, setBrokenAudio] = useState<string | null>(null);

  // Depois do fim, vale só o que foi salvo: o encerramento pode ter corrigido o texto.
  const open = metadata.status === "recording";
  const segments = useMemo(
    () => (open ? mergeSegments(value.segments, live.segments) : value.segments),
    [open, value.segments, live.segments],
  );
  const bookmarks = useMemo(
    () => (open ? mergeBookmarks(value.bookmarks, live.bookmarks) : value.bookmarks),
    [open, value.bookmarks, live.bookmarks],
  );
  const ends = useMemo(() => latestEnds(segments), [segments]);

  const path = value.audio_path;
  const playable = path !== null && path !== brokenAudio;

  const show = useCallback(
    (ms: number) => {
      setActive(segmentNear(segments, ends, ms));
      player.current?.seek(ms);
    },
    [segments, ends],
  );
  // Um pedido vale uma vez: uma releitura não pode puxar o áudio de volta.
  const shown = useRef<Cue | null>(null);
  useEffect(() => {
    if (!cue || cue === shown.current) return;
    shown.current = cue;
    show(cue.ms);
  }, [cue, show]);

  const onTime = useCallback(
    (ms: number) => {
      const now = activeSegment(segments, ends, ms);
      // No silêncio entre duas frases, o destaque fica na última.
      if (now >= 0) setActive(now);
    },
    [segments, ends],
  );

  return (
    <>
      <div className="session-head">
        <h1 dir="auto">{sessionTitle(metadata.title)}</h1>
        <p className="quiet">
          {[
            when(metadata.started_at, new Date()),
            metadata.duration_ms > 0 && duration(metadata.duration_ms),
            statusLabel(metadata.status, recording),
          ]
            .filter(Boolean)
            .join(" · ")}
        </p>
        {warningTexts(value.warnings).map((text) => (
          <p className="banner warning" key={text}>
            {text}
          </p>
        ))}
        {playable && (
          <Player
            key={path}
            ref={player}
            src={audioUrl(path)}
            expectedMs={metadata.duration_ms}
            onTime={onTime}
            onBroken={() => setBrokenAudio(path)}
          />
        )}
        {path !== null && !playable && (
          <p className="banner warning">
            O áudio não pôde ser aberto. A transcrição continua disponível.
          </p>
        )}
        {path === null && !open && <p className="quiet">Esta sessão não tem áudio.</p>}
        {bookmarks.length > 0 && (
          <ul className="bookmarks" aria-label="Marcadores">
            <li className="quiet" aria-hidden="true">
              Marcadores
            </li>
            {bookmarks.map((bookmark, i) => {
              const text = (
                <>
                  {clock(bookmark.timestamp_ms)}
                  {bookmark.label && <bdi>{bookmark.label}</bdi>}
                </>
              );
              return (
                <li key={i}>
                  {playable ? (
                    <button type="button" onClick={() => show(bookmark.timestamp_ms)}>
                      {text}
                    </button>
                  ) : (
                    <span>{text}</span>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </div>
      <div className="columns">
        <Transcript
          segments={segments}
          names={metadata.speakers}
          active={active}
          cue={cue}
          recording={recording}
          partials={live.partials}
          onSeek={playable ? show : null}
          emptyText={
            recording ? "As frases aparecem aqui conforme são ditas." : "Sem transcrição."
          }
        />
        {panel}
      </div>
    </>
  );
}

const FILES: Record<string, string> = {
  "metadata.json": "Os dados desta sessão estão incompletos: um arquivo dela não pôde ser lido.",
  "transcript.json": "O arquivo da transcrição não pôde ser lido. O texto pode estar incompleto.",
  "bookmarks.json": "Os marcadores não puderam ser lidos.",
  "summary.md": "O resumo não pôde ser lido.",
  audio: "O áudio desta sessão não pôde ser usado.",
};

/** O de `notes.md` aparece no lugar das notas. */
export function warningTexts(warnings: DetailWarning[]): string[] {
  const texts = warnings
    .filter((warning) => warning.file !== "notes.md")
    .map((warning) => FILES[warning.file] ?? "Um arquivo desta sessão não pôde ser lido.");
  return [...new Set(texts)];
}
