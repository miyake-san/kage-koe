import type { Channel, Segment } from "../ipc/types";

/** A mesma frase, vinda do evento ao vivo ou do detalhe. */
function sameKey(segment: Segment): string {
  return `${segment.channel}|${segment.start_ms}|${segment.end_ms}|${segment.text}`;
}

/** Junta os finais ao vivo aos do detalhe, em ordem de tempo e sem repetir. */
export function mergeSegments(saved: Segment[], live: Segment[]): Segment[] {
  if (live.length === 0) return saved;
  const seen = new Set(saved.map(sameKey));
  const fresh = live.filter((segment) => {
    const key = sameKey(segment);
    return !seen.has(key) && seen.add(key);
  });
  if (fresh.length === 0) return saved;
  return [...saved, ...fresh].sort((a, b) => a.start_ms - b.start_ms);
}

/** Mantém os objetos que não mudaram, para uma releitura não redesenhar milhares de linhas. */
export function reuseSegments(old: Segment[], read: Segment[]): Segment[] {
  const known = new Map(old.map((segment) => [sameKey(segment), segment]));
  let same = old.length === read.length;
  const merged = read.map((segment, i) => {
    const before = known.get(sameKey(segment));
    const kept = before && before.speaker_id === segment.speaker_id ? before : segment;
    same &&= kept === old[i];
    return kept;
  });
  return same ? old : merged;
}

/** `ends[i]` = o maior fim entre os segmentos `0..=i`. Os dois canais se sobrepõem. */
export function latestEnds(segments: Segment[]): number[] {
  let latest = 0;
  return segments.map((segment) => (latest = Math.max(latest, segment.end_ms)));
}

/** O segmento tocando em `ms`: o que começou por último entre os que não acabaram. -1 = nenhum. */
export function activeSegment(segments: Segment[], ends: number[], ms: number): number {
  let low = 0;
  let high = segments.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if ((segments[middle]?.start_ms ?? 0) <= ms) low = middle + 1;
    else high = middle;
  }
  for (let i = low - 1; i >= 0 && (ends[i] ?? 0) > ms; i -= 1) {
    if ((segments[i]?.end_ms ?? 0) > ms) return i;
  }
  return -1;
}

/** O segmento a mostrar para um instante: o que toca nele ou, no silêncio, o seguinte. */
export function segmentNear(segments: Segment[], ends: number[], ms: number): number {
  const active = activeSegment(segments, ends, ms);
  if (active >= 0) return active;
  const next = segments.findIndex((segment) => segment.start_ms >= ms);
  return next >= 0 ? next : segments.length - 1;
}

/** Muda quando o fim de uma transcrição ao vivo cresce: uma frase pronta ou mais palavras numa parcial. */
export function liveEnd(count: number, partials: Partial<Record<Channel, string>>): string {
  return JSON.stringify([count, partials.LocalMic, partials.SystemAudio, partials.Mixed]);
}

/** Quanto depois de uma rolagem nossa um `scroll` ainda é dela. */
const OWN_SCROLL_MS = 200;

/** Um `scroll` que não é efeito de uma rolagem nossa é do usuário: para de acompanhar. */
export function isUserScroll(now: number, ownScrollAt: number): boolean {
  return now - ownScrollAt > OWN_SCROLL_MS;
}
