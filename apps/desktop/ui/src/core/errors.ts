import { ERROR_CODES, type ErrorCode } from "../ipc/types";
import { hidePaths } from "./text";

export interface Failure {
  /** `null`: um código desconhecido, um erro do próprio Tauri (string) ou qualquer outra coisa. */
  code: ErrorCode | null;
  text: string;
}

const TEXTS: Record<ErrorCode, string> = {
  not_ready: "As gravações ainda estão sendo abertas. Tente de novo em instantes.",
  unavailable: "As gravações não abriram. Saia do KageKoe pelo menu da barra e abra de novo.",
  closing: "O KageKoe está encerrando.",
  busy: "Já existe uma gravação em andamento.",
  not_active: "Esta gravação já terminou.",
  still_starting: "A gravação ainda está começando. Tente de novo em instantes.",
  canceled: "A gravação foi cancelada antes de começar.",
  start_failed: "A gravação não começou.",
  finalize_failed:
    "A gravação parou, mas não foi finalizada. O áudio gravado está no disco e será recuperado.",
  bookmark_failed: "O marcador não foi gravado.",
  unsupported: "Isso não é possível nesta versão.",
  invalid_input: "O texto é grande demais ou tem caracteres que não são aceitos.",
  not_found: "Esta sessão não existe mais no disco.",
  conflict: "O arquivo mudou fora do KageKoe.",
  corrupted_file: "Um arquivo desta sessão está ilegível.",
  storage: "Não foi possível ler ou gravar no disco.",
};

const GENERIC = "Algo deu errado. Tente de novo.";

/** Os códigos em que o motivo dado pelo Rust ajuda quem usa. */
const WITH_REASON: ReadonlySet<ErrorCode> = new Set(["start_failed", "unavailable"]);

export function toFailure(error: unknown): Failure {
  const { code, message } =
    typeof error === "object" && error !== null
      ? (error as { code?: unknown; message?: unknown })
      : {};
  const known = ERROR_CODES.find((c) => c === code);
  if (!known) return { code: null, text: GENERIC };
  const reason = WITH_REASON.has(known) && typeof message === "string" ? tidy(message) : "";
  return { code: known, text: reason ? `${TEXTS[known]} Motivo: ${reason}` : TEXTS[known] };
}

function tidy(message: string): string {
  return hidePaths(message).replace(/^a gravação não começou: /, "").trim();
}
