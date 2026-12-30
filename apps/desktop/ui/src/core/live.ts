// O que os eventos do Core contam sobre uma sessão, enquanto ela grava e logo depois.

import type { Channel, CoreEvent, KnownCoreEvent, Segment, SessionId } from "../ipc/types";
import { coreMessage } from "./text";

export interface Notice {
  /** Um aviso novo com a mesma chave substitui o anterior. */
  key: string;
  text: string;
}

export interface LiveBookmark {
  timestamp_ms: number;
  label: string | null;
}

export interface Live {
  segments: Segment[];
  bookmarks: LiveBookmark[];
  /** A frase em andamento de cada canal. */
  partials: Partial<Record<Channel, string>>;
  notices: Notice[];
}

export const NOTHING_LIVE: Live = { segments: [], bookmarks: [], partials: {}, notices: [] };

export type LiveById = Readonly<Record<SessionId, Live>>;

/** Sessões lembradas: a atual e as que acabaram há pouco. */
const KEPT = 3;
const MAX_NOTICES = 5;

const KNOWN: ReadonlySet<string> = new Set<KnownCoreEvent["type"]>([
  "transcript_segment_ready",
  "transcript_partial",
  "bookmark_added",
  "session_warning",
  "audio_silence_warning",
  "audio_analysis_disabled",
  "session_failed",
  "session_completed",
]);

export function isKnown(event: CoreEvent): event is KnownCoreEvent {
  return KNOWN.has(event.type);
}

export function sessionOf(event: KnownCoreEvent): SessionId {
  return event.type === "transcript_segment_ready" ? event.segment.session_id : event.session_id;
}

export function onLiveEvent(all: LiveById, event: KnownCoreEvent): LiveById {
  const id = sessionOf(event);
  return put(all, id, apply(all[id] ?? NOTHING_LIVE, event));
}

export function addNotices(all: LiveById, id: SessionId, messages: string[]): LiveById {
  const before = all[id] ?? NOTHING_LIVE;
  return put(
    all,
    id,
    messages.reduce((live, message) => warn(live, message), before),
  );
}

export function dismissNotices(all: LiveById, id: SessionId): LiveById {
  const live = all[id];
  return live ? { ...all, [id]: { ...live, notices: [] } } : all;
}

function put(all: LiveById, id: SessionId, live: Live): LiveById {
  if (all[id]) return { ...all, [id]: live };
  // As chaves saem na ordem em que entraram.
  const kept = Object.entries(all).slice(1 - KEPT);
  return { ...Object.fromEntries(kept), [id]: live };
}

function apply(live: Live, event: KnownCoreEvent): Live {
  switch (event.type) {
    case "transcript_segment_ready": {
      const { segment } = event;
      return {
        ...heard(live, segment.channel),
        segments: [...live.segments, segment],
        partials: { ...live.partials, [segment.channel]: "" },
      };
    }
    case "transcript_partial":
      return {
        ...(event.text ? heard(live, event.channel) : live),
        partials: { ...live.partials, [event.channel]: event.text },
      };
    case "bookmark_added": {
      const { timestamp_ms, label } = event;
      return { ...live, bookmarks: [...live.bookmarks, { timestamp_ms, label }] };
    }
    case "session_warning":
      return warn(live, event.message);
    case "audio_silence_warning":
      return notify(
        live,
        silence(event.channel),
        event.channel === "LocalMic"
          ? "Nenhum som chega do microfone."
          : "Nenhum som chega da reunião.",
      );
    case "audio_analysis_disabled":
      return notify(live, "analysis", "A transcrição parou. O áudio continua sendo gravado.");
    case "session_failed":
      return {
        ...notify(
          live,
          "failed",
          "A gravação falhou. O áudio gravado até aqui está no disco e será recuperado.",
        ),
        partials: {},
      };
    case "session_completed":
      return { ...live, partials: {} };
  }
}

const silence = (channel: Channel) => `silence:${channel}`;

/** Houve fala no canal: o aviso de silêncio dele não vale mais. */
function heard(live: Live, channel: Channel): Live {
  const notices = live.notices.filter((notice) => notice.key !== silence(channel));
  return notices.length === live.notices.length ? live : { ...live, notices };
}

/** O mesmo aviso chega por evento e na resposta da parada: o texto já tratado é que os iguala. */
function warn(live: Live, message: string): Live {
  const text = coreMessage(message);
  return notify(live, text, text);
}

function notify(live: Live, key: string, text: string): Live {
  const others = live.notices.filter((notice) => notice.key !== key);
  return { ...live, notices: [...others, { key, text }].slice(-MAX_NOTICES) };
}

/** Os marcadores do detalhe mais os que chegaram depois da leitura, em ordem de tempo. */
export function mergeBookmarks(saved: LiveBookmark[], live: LiveBookmark[]): LiveBookmark[] {
  const key = (b: LiveBookmark) => `${b.timestamp_ms}|${b.label ?? ""}`;
  const seen = new Set(saved.map(key));
  const fresh = live.filter((bookmark) => !seen.has(key(bookmark)));
  if (fresh.length === 0) return saved;
  return [...saved, ...fresh].sort((a, b) => a.timestamp_ms - b.timestamp_ms);
}
