# ADR-0007: Pipeline Conversor AST Pure-Rust (`comrak` + `typst` + `docx-rs`) e Agendador Híbrido

- **Status:** Aceito
- **Data:** 2026-12-05
- **Origem:** [RFC 07 §1.2.1 e §5 (Marco 2)](../rfcs/07-master-blueprint.md), [RFC 04](../rfcs/04-storage-templates-converter-scheduler.md)

## Contexto
Converter atas Markdown para PDF/DOCX costuma exigir Pandoc, LaTeX, LibreOffice ou Chromium, todos pesados, externos e frágeis no modo portátil. As exportações agendadas precisam sobreviver a suspensão/hibernação e não podem rodar em duplicidade quando GUI e CLI disparam ao mesmo tempo.

## Decisão
1. **Conversor (`kage-mod-converter`):**
   - pipeline `comrak` (GFM + frontmatter + callouts) → `DocumentIr` → `typst` + `typst-pdf` para PDF, `docx-rs` para DOCX, além de HTML sanitizado, TXT e SRT/VTT;
   - `KageTypstWorld` em memória, com rede desativada e sandbox de diretório;
   - escape obrigatório de todo texto vindo do AST (bloqueia injeções como `#read("/etc/passwd")`);
   - fontes `Inter` e `JetBrains Mono` embarcadas via `include_bytes!`.
2. **Agendador (`kage-mod-scheduler`):**
   - expressões `croner` + `chrono-tz`, com catch-up coalescido (uma execução por janela perdida);
   - lock cross-process com `fs2` (`AppRuntimeDirs.locks_dir/scheduler.lock`);
   - exportação incremental por SHA-256 (`export_artifact_hashes`);
   - acionamento por OS timers user-space (LaunchAgent a cada 300 s, Task Scheduler, `systemd --user`) invocando `kage run-scheduled-exports` ([ADR-0004](0004-cli-split-and-swiftpm-partitioning.md)).
3. Os segredos dos destinos (S3/SFTP/WebDAV/Webhook) ficam só no `SecretVault`, nunca em `export_jobs`.

## Consequências
- **Positivas:** zero dependências externas instaladas; PDF/DOCX gerados em menos de 100 ms; binário portátil autocontido; exportação idempotente após suspensão.
- **Trade-offs:** o binário fica maior (Typst + fontes); a fidelidade de layout DOCX é limitada ao que `docx-rs` suporta; os temas precisam ser escritos em Typst.
- **Status de implementação:** previsto para o Marco 2.
