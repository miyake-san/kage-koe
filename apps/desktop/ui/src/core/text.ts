// Textos e formatos da tela.

import type { Channel, SessionStatus } from "../ipc/types";

/** `1:02:03` ou `02:03`. */
export function clock(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const two = (n: number) => String(n).padStart(2, "0");
  const [h, m, s] = [Math.floor(total / 3600), Math.floor(total / 60) % 60, total % 60];
  return h > 0 ? `${h}:${two(m)}:${two(s)}` : `${two(m)}:${two(s)}`;
}

/** `45 s`, `12 min`, `1 h 05 min`. */
export function duration(ms: number): string {
  const seconds = Math.round(ms / 1000);
  if (seconds < 60) return `${seconds} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  return `${Math.floor(minutes / 60)} h ${String(minutes % 60).padStart(2, "0")} min`;
}

/** `hoje, 14:05`, `ontem, 09:30`, `12 de mar., 16:00`; com o ano, se não for o atual. */
export function when(iso: string, now: Date): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "data desconhecida";
  const time = date.toLocaleTimeString("pt-BR", { hour: "2-digit", minute: "2-digit" });
  const midnight = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  // Arredondado: um dia de mudança de horário não tem 24 horas.
  const days = Math.round((midnight(now) - midnight(date)) / 86_400_000);
  if (days === 0) return `hoje, ${time}`;
  if (days === 1) return `ontem, ${time}`;
  const day = date.toLocaleDateString("pt-BR", {
    day: "numeric",
    month: "short",
    year: date.getFullYear() === now.getFullYear() ? undefined : "numeric",
  });
  return `${day}, ${time}`;
}

/** Uma gravação feita pelo atalho ou pelo menu não tem título. */
export function sessionTitle(title: string): string {
  return title.trim() || "Sem título";
}

export function statusLabel(status: SessionStatus, live: boolean): string {
  if (live) return "Gravando";
  switch (status) {
    case "completed":
      return "Concluída";
    case "recovered":
      return "Recuperada";
    case "failed":
      return "Falhou";
    // Interrompida e ainda não recuperada, ou gravada agora por outro programa (a linha de comando).
    case "recording":
      return "Não finalizada";
  }
}

export function speaker(
  segment: { channel: Channel; speaker_id: string | null },
  names: Record<string, string>,
): string {
  const named = segment.speaker_id === null ? undefined : names[segment.speaker_id];
  if (named) return named;
  if (segment.channel === "LocalMic") return "Você";
  return segment.channel === "SystemAudio" ? "Reunião" : "Áudio";
}

/**
 * Troca cada caminho absoluto por "um arquivo": eles levam o nome do usuário e o título da sessão.
 * Na dúvida, corta de mais. Nos erros o Rust já os trocou por `<caminho>`, com esta mesma regra; nos
 * eventos eles chegam crus. O mesmo aviso, pelos dois lados, precisa dar o mesmo texto.
 */
export function hidePaths(text: string): string {
  return text
    .replace(
      /(^|[^\p{L}\p{N}/.~>])\/[^\s/"'`;,:()<>][^\s"'`;,:()<>]*(?: [^\s"'`;,:()<>]*\/[^\s"'`;,:()<>]*)*/gu,
      "$1um arquivo",
    )
    .replaceAll("<caminho>", "um arquivo");
}

/** Um aviso do Core, numa linha, sem caminhos nem nomes internos. */
export function coreMessage(message: string): string {
  const text = hidePaths(message)
    .replaceAll("SystemAudio", "áudio da reunião")
    .replaceAll("LocalMic", "microfone")
    .replace(/\s+/g, " ")
    .trim();
  const line = text.charAt(0).toUpperCase() + text.slice(1);
  return line.length > 240 ? `${line.slice(0, 239).trimEnd()}…` : line;
}

export interface Piece {
  text: string;
  hit: boolean;
}

/**
 * Separa os termos achados, que vêm entre colchetes. Um colchete do próprio texto também chega
 * assim: só vira destaque o que começa com um dos termos digitados.
 */
export function highlight(snippet: string, query: string): Piece[] {
  const terms = query.split(/\s+/).map(fold).filter(Boolean);
  const pieces: Piece[] = [];
  const push = (text: string, hit: boolean) => {
    const last = pieces.at(-1);
    if (!text) return;
    if (last && last.hit === hit) last.text += text;
    else pieces.push({ text, hit });
  };
  let end = 0;
  for (const match of snippet.matchAll(/\[([^[\]]+)\]/g)) {
    const inner = match[1] ?? "";
    if (!terms.some((term) => fold(inner).startsWith(term))) continue;
    push(snippet.slice(end, match.index), false);
    push(inner, true);
    end = match.index + match[0].length;
  }
  push(snippet.slice(end), false);
  return pieces;
}

/** Sem acentos, caixa nem pontuação, como a busca compara. */
function fold(text: string): string {
  return text
    .normalize("NFD")
    .replace(/[^\p{L}\p{N}]/gu, "")
    .toLowerCase();
}
