# RFCs — Fase 2 (Deep-Dive Modular & Master Blueprint)

Estas especificações técnicas expandem o [Relatório Mestre de Arquitetura](../architecture/00-master-architecture-report.md) e os [ADRs](../adrs/) em contratos detalhados prontos para revisão e implementação incremental.

## Especificações Geradas & Prompts de Origem

| # | RFC (Especificação) | Status | Anel Arquitetural | Prompt de Origem | Escopo Principal |
| :--- | :--- | :--- | :--- | :--- | :--- |
| 01 | [`01-audio-stealth.md`](01-audio-stealth.md) | `Draft` | **Core** + Shell Stealth | [`01-audio-stealth.prompt.md`](01-audio-stealth.prompt.md) | Captura dual-track (Process Tap / WASAPI / PipeWire), pipeline lock-free + VAD e Stealth em camadas |
| 02 | [`02-stt-diarization-router.md`](02-stt-diarization-router.md) | `Draft` | **Core** | [`02-stt-diarization-router.prompt.md`](02-stt-diarization-router.prompt.md) | Apple Speech (`SpeechAnalyzer`/`SFSpeechRecognizer`), workers Whisper/Parakeet, diarização/voiceprints e Model Router |
| 03 | [`03-voice-studio-voicebox.md`](03-voice-studio-voicebox.md) | `Draft` | **Módulo** | [`03-voice-studio-voicebox.prompt.md`](03-voice-studio-voicebox.prompt.md) | Voice Studio em 3 camadas (ONNX, sidecar `uv` Voicebox, API/LAN), timeline M4B/MP3, Ditado Global e MCP |
| 04 | [`04-storage-templates-converter-scheduler.md`](04-storage-templates-converter-scheduler.md) | `Draft` | **Core Storage** + **Módulos** | [`04-storage-templates-converter-scheduler.prompt.md`](04-storage-templates-converter-scheduler.prompt.md) | Filesystem-First + SQLite FTS5/vec, templates MiniJinja, conversor AST→Typst/DOCX e agendador com catch-up |
| 05 | [`05-calendar-integrations.md`](05-calendar-integrations.md) | `Draft` | **Módulo** | [`05-calendar-integrations.prompt.md`](05-calendar-integrations.prompt.md) | EventKit, Google/Outlook OAuth PKCE, iCloud CalDAV, `.ics`, cofre `keyring` e automação via `kage-core-bus` |
| 06 | [`06-build-packaging-security.md`](06-build-packaging-security.md) | `Draft` | **Cross-Cutting** | [`06-build-packaging-security.prompt.md`](06-build-packaging-security.prompt.md) | Codesign *self-signed* TCC permanente, setup admin/portátil, SQLCipher/`age` e pipeline `just` + CI |
| 07 | [`07-master-blueprint.md`](07-master-blueprint.md) | `Draft` | **Blueprint Consolidado** | [`07-master-consolidator.prompt.md`](07-master-consolidator.prompt.md) | Auditoria hexagonal, resolução de conflitos, schema SQLite unificado, riscos, ADRs propostos e Roadmap (Marcos 0–4) |
| 08 | [`08-workflows.md`](08-workflows.md) | `Draft` | **Módulos (Scheduler/Workflows)** | — | Motor genérico de workflows (gatilhos + passos encadeados) sobre `pipeline_jobs`, generalizando o `export_jobs` do agendador (RFC 07 §6.1.2); lida pela T08 |

## Governança
- ✅ **2026-12-05:** as 4 decisões abertas da [RFC 07 §6.1](07-master-blueprint.md#61-decisões-do-mantenedor-aceitas-em-2026-12-05) foram aceitas e formalizadas nos ADRs [`0004`](../adrs/0004-cli-split-and-swiftpm-partitioning.md)–[`0008`](../adrs/0008-hybrid-calendar-integration.md). O **Marco 0** começou (fatia 1: `kage-core-bus` + `kage-core-storage`); os desvios de implementação estão na RFC 07 §6.1.1.
- ✅ **Marco 0, fatia 2:** `native/macos-bridge/Package.swift` particionado (`KageMacFFI` + `KageMacAudio`/`KageMacSpeech`/`KageMacStealth`/`KageMacCalendar`), com o Process Tap implementado em `KageMacAudio`.
- ✅ **Marco 0 fechado (2026-12-24)** e **lotes 1 a 13 na `main`** (PR #6 `b038219`, 2026-12-30); app instalado em aceite final (`como-testar.md` §2x, etapas 1–3 ✅).
- ✅ **Diagramas iniciais** em `docs/architecture/diagrams/` (T20, 2026-12-15; pendente atualizar após T44/T47–T52 para `Draft → Accepted` da RFC 07).
- ✅ **2026-12-30 — [ADR-0009](../adrs/0009-competitive-benchmark-and-feature-coverage.md) aceita:** benchmark atualizado (TypeWhisper, VoiceInk, Voicebox, Humla e Anarlog). Blocos **B1–B4** e manutenção do shell Tauri v2 (com gatilho de revisão na T51) aprovados para atualização incremental das RFCs 01–05, 07 e 08; bloco C adiado pós-Marco 4; bloco D confirmado como rejeitado.
