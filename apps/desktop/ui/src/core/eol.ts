// Um campo de texto do HTML só conhece `\n`. Sem isto, mudar uma letra de um arquivo com `\r\n`
// trocaria todas as quebras de linha dele.

export function normalizeEol(text: string): string {
  return text.replace(/\r\n?/g, "\n");
}

/**
 * `text` com as quebras de `original`: as linhas do começo e do fim que não mudaram ficam com a sua, e
 * as do meio, com a mais comum do arquivo.
 */
export function restoreEol(original: string, text: string): string {
  if (!original.includes("\r")) return text;
  const eols = original.match(/\r\n?|\n/g) ?? [];
  const before = normalizeEol(original).split("\n");
  const after = text.split("\n");

  const shorter = Math.min(before.length, after.length);
  let head = 0;
  while (head < shorter && before[head] === after[head]) head += 1;
  let tail = 0;
  while (tail < shorter - head && before.at(-1 - tail) === after.at(-1 - tail)) tail += 1;

  const common = eols.filter((eol) => eol === "\r\n").length * 2 >= eols.length ? "\r\n" : "\n";
  // A quebra `i` vem depois da linha `i`; as `tail` últimas linhas têm `tail` quebras antes delas.
  const breaks = after.length - 1;
  let out = after[0] ?? "";
  for (let i = 0; i < breaks; i += 1) {
    const fromEnd = breaks - i;
    const kept =
      i < head ? eols[i] : fromEnd <= tail ? eols[eols.length - fromEnd] : undefined;
    out += (kept ?? common) + after[i + 1];
  }
  return out;
}
