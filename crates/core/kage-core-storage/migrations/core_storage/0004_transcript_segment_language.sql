-- core_storage v4: idioma por segmento (T29, decisão do mantenedor de 2026-12-16).
--
-- `language` guarda a tag BCP-47 (`pt-BR`, `en-US`) do `TranscriptSegment::language`: o locale
-- com que o canal foi reconhecido (`--lang` para "Você", `--lang-remote` para "Remoto") ou o que o
-- provedor informou. Nulo quando ninguém sabe o idioma e nos segmentos gravados antes da v4.
--
-- Só acrescenta uma coluna anulável: as linhas existentes ficam intactas (com `language = NULL`)
-- e os triggers do `transcript_fts` (que leem só `text`) não mudam.

ALTER TABLE transcript_segments ADD COLUMN language TEXT;
