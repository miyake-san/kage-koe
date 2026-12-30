import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

import { clock, speaker } from "../core/text";
import { isUserScroll, liveEnd } from "../core/transcript";
import type { Channel, Segment } from "../ipc/types";
import { useRoving } from "./roving";

interface Props {
  segments: Segment[];
  names: Record<string, string>;
  /** O segmento em destaque; -1 = nenhum. */
  active: number;
  /** Muda a cada pedido de mostrar um instante: volta a acompanhar. */
  cue: object | null;
  /** A sessão está gravando: acompanha o fim, em vez do áudio. */
  recording: boolean;
  partials: Partial<Record<Channel, string>>;
  /** `null` = não há áudio para levar até o instante. */
  onSeek: ((ms: number) => void) | null;
  emptyText: string;
}

const CHANNELS: Channel[] = ["LocalMic", "SystemAudio", "Mixed"];

export const Transcript = memo(function Transcript(props: Props) {
  const { segments, names, active, cue, recording, partials, onSeek, emptyText } = props;
  const box = useRef<HTMLDivElement>(null);
  const ownScrollAt = useRef(0);
  const [following, setFollowing] = useState(true);
  const roving = useRoving(active, segments.length);

  const scrollTo = useCallback((to: (el: HTMLElement) => void) => {
    const scroll = () => {
      if (!box.current) return;
      ownScrollAt.current = performance.now();
      to(box.current);
    };
    scroll();
    // As linhas fora da tela têm altura estimada. Ao aparecerem, empurram o alvo, e isso leva alguns
    // quadros para assentar.
    let frames = 4;
    const settle = () => {
      scroll();
      frames -= 1;
      if (frames > 0) frame = requestAnimationFrame(settle);
    };
    let frame = requestAnimationFrame(settle);
    return () => cancelAnimationFrame(frame);
  }, []);

  useEffect(() => {
    if (cue) setFollowing(true);
  }, [cue]);

  useLayoutEffect(() => {
    if (!following || recording || active < 0) return;
    return scrollTo((el) => {
      const row = el.querySelector(`[data-row="${active}"]`);
      if (!row) return;
      const [outer, inner] = [el.getBoundingClientRect(), row.getBoundingClientRect()];
      el.scrollTop += inner.top - outer.top - (outer.height - inner.height) / 2;
    });
  }, [following, recording, active, cue, scrollTo]);

  const talking = CHANNELS.filter((channel) => partials[channel]);
  const end = liveEnd(segments.length, partials);
  useLayoutEffect(() => {
    if (!following || !recording) return;
    return scrollTo((el) => {
      el.scrollTop = el.scrollHeight;
    });
  }, [following, recording, end, scrollTo]);

  return (
    <section className="transcript" aria-label="Transcrição">
      <div className="section-head">
        <h2>Transcrição</h2>
        <button
          type="button"
          className="toggle"
          aria-pressed={following}
          title={recording ? "Rola até a última frase" : "Rola junto com o áudio"}
          onClick={() => setFollowing(!following)}
        >
          Acompanhar
        </button>
      </div>
      <div
        className="scroll"
        ref={box}
        tabIndex={0}
        role="group"
        aria-label="Texto da transcrição"
        onWheel={() => setFollowing(false)}
        onScroll={() => {
          if (isUserScroll(performance.now(), ownScrollAt.current)) setFollowing(false);
        }}
      >
        {segments.length === 0 && talking.length === 0 && <p className="empty">{emptyText}</p>}
        <ol className="segments" {...roving.list}>
          {segments.map((segment, i) => (
            <Row
              key={i}
              index={i}
              segment={segment}
              who={speaker(segment, names)}
              active={i === active}
              tabStop={i === roving.stop}
              onSeek={onSeek}
            />
          ))}
        </ol>
        {recording &&
          talking.map((channel) => (
            <p className="partial" key={channel}>
              <span className="who">{speaker({ channel, speaker_id: null }, names)}</span>
              <span dir="auto">{partials[channel]}…</span>
            </p>
          ))}
      </div>
    </section>
  );
});

interface RowProps {
  index: number;
  segment: Segment;
  who: string;
  active: boolean;
  tabStop: boolean;
  onSeek: ((ms: number) => void) | null;
}

const Row = memo(function Row({ index, segment, who, active, tabStop, onSeek }: RowProps) {
  const at = clock(segment.start_ms);
  return (
    <li
      className={`segment ${segment.channel}`}
      data-row={index}
      aria-current={active ? "true" : undefined}
      onClick={
        onSeek
          ? (event) => {
              // Selecionar um trecho para copiar não é um clique.
              const copying = !(window.getSelection()?.isCollapsed ?? true);
              if (!copying || event.target instanceof HTMLButtonElement) onSeek(segment.start_ms);
            }
          : undefined
      }
    >
      {onSeek ? (
        <button
          type="button"
          className="time"
          data-roving={index}
          tabIndex={tabStop ? 0 : -1}
          aria-label={`Ouvir a partir de ${at}`}
        >
          {at}
        </button>
      ) : (
        <span className="time">{at}</span>
      )}
      <span className="who" dir="auto">
        {who}
      </span>
      <span className="said" dir="auto">
        {segment.text}
      </span>
    </li>
  );
});
