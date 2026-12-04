# ADR-0001: Rust + Tauri v2 com Arquitetura Hexagonal (Micro-Core Reutilizável)

- **Status:** Aceito
- **Data:** 2026-12-04

## Contexto
O `kage-koe` precisa capturar áudio em tempo real sem jitter, rodar modelos locais de IA (Whisper, Parakeet, Silero VAD, Kokoro ONNX), converter Markdown para PDF/DOCX sem dependências externas pesadas, rodar em macOS (prioridade), Windows e Linux e permitir que o núcleo (`captura → transcrição → armazenamento`) seja reutilizado por múltiplos recursos (reuniões, ditado global, Voice Studio, agendador CLI, MCP).

## Decisão
1. Adotar **Rust + Tauri v2** (com ponte nativa enxuta em **Swift** no macOS para Core Audio Process Tap, Apple Speech e EventKit).
2. Separar rigidamente o workspace em **Anel Interno (`crates/core/*`)** e **Anel Externo (`crates/modules/*` + `apps/desktop`)**, proibindo qualquer dependência do Core para módulos externos ou UI.
3. Comunicar módulos externos com o Core via `kage-core-bus` (eventos imutáveis), traits de porta e `kage-core-storage`.

## Consequências
- **Positivas:** zero GC em callbacks de áudio, ecossistema nativo (`whisper-rs`, `ort`, `typst`, `docx-rs`), Core testável isoladamente (`cargo test -p 'kage-core-*'`) e reutilizável em modo CLI headless.
- **Trade-offs:** exige toolchain Rust + Swift no macOS e disciplina para manter fronteiras limpas entre crates.
