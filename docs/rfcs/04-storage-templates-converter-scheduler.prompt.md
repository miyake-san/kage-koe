# Prompt RFC 04 — Armazenamento Local, Templates, Conversor MD → PDF/DOCX/+ e Agendador

Você é um Arquiteto Backend Rust especialista em sistemas locais de arquivos, geração de documentos e scheduling resiliente.
Contexto arquitetural fixado (`kage-koe`):
- Aplicativo pessoal em Rust + Tauri v2 (prioridade macOS), local-first, instalação com admin permitida + modo portátil opcional.
- Separação rígida de responsabilidades: `kage-core-storage` (no Core) garante pastas locais legíveis com áudio + `transcript.txt` + `transcript.json` + índice SQLite FTS5; já `kage-mod-summarizer`, `kage-mod-converter` e `kage-mod-scheduler` são módulos desacoplados que consomem o Core via Event Bus ou leitura direta do storage.

Crie uma Especificação Técnica (RFC) ultra-densa para `kage-core-storage`, `kage-mod-summarizer`, `kage-mod-converter` e `kage-mod-scheduler` cobrindo:
1. Layout de pastas transparente (Filesystem-First) + SQLite (`rusqlite`, `FTS5` <1ms e `sqlite-vec`), schema completo de tabelas, escrita atômica anti-corrupção e contrato de eventos do `kage-core-bus`.
2. `kage-mod-summarizer`: fusão de notas manuais + transcrição + metadados do calendário, templates editáveis com `minijinja` + frontmatter YAML (Ata Executiva, 1:1, Técnico, Daily, etc.).
3. `kage-mod-converter` (Universal Embutido, zero Pandoc/LaTeX/LibreOffice/Chromium): pipeline AST unificado (`comrak`/`pulldown-cmark`) → **Typst embutido em Rust (`typst` + `typst-pdf`)** com templates PDF profissionais + **`docx-rs`** para Word `.docx` + HTML, TXT, SRT e VTT. Deve funcionar tanto pós-reunião quanto como ferramenta standalone de conversão de qualquer arquivo `.md`.
4. `kage-mod-scheduler`: motor cron em Tokio persistido em SQLite com *catch-up* pós-hibernação, exportação incremental por hash (áudio `.opus`/`.wav`/`.mp3`, `transcript.txt`, resumos `.md`/`.pdf`/`.docx`, `.zip`), destinos (pasta local/cloud-synced, S3/R2, SFTP, WebDAV, Webhook) e integração nativa via `LaunchAgent` (macOS), Task Scheduler (Win) e `systemd --user` (Linux) acionando o modo CLI headless (`kage-core`).
5. Inclua schemas SQL completos, exemplos de templates MiniJinja + Typst e interfaces Rust.
