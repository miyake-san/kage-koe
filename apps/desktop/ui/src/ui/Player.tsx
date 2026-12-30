import { useEffect, useImperativeHandle, useRef, useState, type Ref } from "react";

import { clock } from "../core/text";

export interface PlayerHandle {
  seek(ms: number): void;
}

interface Props {
  src: string;
  /** A duração gravada nos metadados, até o áudio dizer a dele. */
  expectedMs: number;
  onTime: (ms: number) => void;
  onBroken: () => void;
  ref: Ref<PlayerHandle>;
}

const RATES = [1, 1.25, 1.5, 2];

export function Player({ src, expectedMs, onTime, onBroken, ref }: Props) {
  const audio = useRef<HTMLAudioElement>(null);
  /** Pedido antes de o áudio abrir. */
  const pending = useRef<number | null>(null);
  const [playing, setPlaying] = useState(false);
  const [atMs, setAtMs] = useState(0);
  const [lengthMs, setLengthMs] = useState(expectedMs);
  const [rate, setRate] = useState(1);

  const seek = (ms: number) => {
    const el = audio.current;
    if (!el) return;
    setAtMs(ms);
    if (el.readyState >= HTMLMediaElement.HAVE_METADATA) el.currentTime = ms / 1000;
    else pending.current = ms;
  };
  useImperativeHandle(ref, () => ({ seek }));

  // Esconder a janela (⌘⇧H) não pode deixar a reunião tocando.
  useEffect(() => {
    const onVisibility = () => {
      if (document.hidden) audio.current?.pause();
    };
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, []);

  const tell = () => {
    const el = audio.current;
    if (!el || pending.current !== null) return;
    const ms = Math.round(el.currentTime * 1000);
    setAtMs(ms);
    onTime(ms);
  };

  return (
    <div className="player" role="group" aria-label="Áudio da sessão">
      <audio
        ref={audio}
        src={src}
        preload="metadata"
        onLoadedMetadata={({ currentTarget: el }) => {
          if (Number.isFinite(el.duration)) setLengthMs(el.duration * 1000);
          if (pending.current !== null) el.currentTime = pending.current / 1000;
          pending.current = null;
        }}
        onTimeUpdate={tell}
        onSeeked={tell}
        onPlay={() => setPlaying(true)}
        onPause={() => setPlaying(false)}
        onError={onBroken}
      />
      <button
        type="button"
        className="play"
        aria-label={playing ? "Pausar" : "Reproduzir"}
        onClick={() => {
          const el = audio.current;
          // Uma recusa chega também pelo `onError`.
          if (el?.paused) void el.play().catch(() => {});
          else el?.pause();
        }}
      >
        <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
          <path d={playing ? "M4 3h3v10H4zM9 3h3v10H9z" : "M4 2.5v11l9-5.5z"} />
        </svg>
      </button>
      <span className="elapsed">{clock(atMs)}</span>
      <input
        type="range"
        min={0}
        max={Math.max(1, Math.round(lengthMs))}
        step={1000}
        value={Math.min(atMs, lengthMs)}
        aria-label="Posição no áudio"
        aria-valuetext={`${clock(atMs)} de ${clock(lengthMs)}`}
        onChange={(event) => seek(Number(event.target.value))}
      />
      <span className="elapsed quiet">{clock(lengthMs)}</span>
      <select
        value={rate}
        aria-label="Velocidade"
        onChange={(event) => {
          const next = Number(event.target.value);
          setRate(next);
          if (audio.current) audio.current.playbackRate = next;
        }}
      >
        {RATES.map((value) => (
          <option key={value} value={value}>
            {value.toLocaleString("pt-BR")}×
          </option>
        ))}
      </select>
    </div>
  );
}
