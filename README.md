# kage-koe (影声 — Shadow Voice)

> **Local-First Stealth Capture, Hybrid Transcription, Document Converter & Voice Studio.**
> Construído em **Rust + Tauri v2** (com ponte nativa enxuta em **Swift** no macOS), projetado com arquitetura hexagonal de baixo acoplamento para macOS (prioridade), Windows e Linux.

---

## Visão Geral

`kage-koe` combina os melhores conceitos de cinco referências open-source — [Biscotti](https://github.com/scosman/Biscotti) *(referência arquitetural clean-room)*, [Humla](https://github.com/michaelwilhelmsen/humla), [Voicebox](https://github.com/jamiepine/voicebox), [Anarlog](https://github.com/fastrepl/anarlog) e [Meetily](https://github.com/Zackriya-Solutions/meetily) — em uma arquitetura modular onde um **Core reutilizável** serve todos os recursos de alto nível:

- **Captura Zero-Bot & Stealth Máximo:** áudio dual-track (microfone + sistema via Core Audio Process Tap / WASAPI Loopback / PipeWire), invisível no Dock (`LSUIElement`), `set_content_protected(true)` e modo headless com atalhos globais + auto-hide.
- **Transcrição Híbrida + Model Router com Failover:** Apple Speech (`SpeechAnalyzer` / `SFSpeechRecognizer`), modelos locais (`whisper.cpp`, NVIDIA Parakeet) e APIs BYOK (Deepgram, Soniox, Groq, OpenAI, Gemini) protegidos por *Circuit Breaker* e fila anti-perda.
- **Armazenamento Transparente:** pastas locais legíveis (`audio.flac` lossless padrão com gravação anti-crash `.wav.part`, `transcript.txt`, `transcript.json`, `notes.md`, `summary.md`, `bookmarks.json`) indexadas por SQLite FTS5.
- **Templates + Conversor Universal Embutido:** `minijinja` para resumos (fusão notas manuais + transcrição) + conversão em Rust puro de **Markdown → PDF (Typst), DOCX (`docx-rs`), HTML, SRT/VTT e TXT** sem Pandoc/LaTeX/LibreOffice.
- **Exportação Agendada:** cron interno com *catch-up* pós-hibernação + `LaunchAgent`/Task Scheduler/`systemd --user` para exportar áudio, `.txt` e resumos.
- **Integração de Calendários:** macOS EventKit, Google Calendar (OAuth PKCE), Outlook/Microsoft Graph, iCloud CalDAV e iCal (`.ics` / `webcal://`).
- **Voice Studio (Estilo Voicebox):** 3 camadas plugáveis — TTS ONNX leve embutido, sidecar sob demanda (clonagem ~10s, Voice Design, Qwen3-TTS/Kokoro/Chatterbox/OmniVoice/TADA) e timeline multi-track para histórias/podcasts (MP3/M4B).
- **Ditado Global & MCP:** ditado por atalho reutilizando o Core + servidor MCP / API OpenAI-compatível local.

---

## Arquitetura Modular (Core vs. Módulos)

```text
kage-koe/
├── crates/
│   ├── core/                         # ANEL INTERNO — Core Reutilizável (zero dep. de UI/LLM/PDF/Calendário)
│   │   ├── kage-core-bus/            # Eventos de domínio, comandos e Pub/Sub Tokio
│   │   ├── kage-core-audio/          # Captura dual-track / mic-only + gravador anti-crash
│   │   ├── kage-core-vad/            # Silero ONNX VAD
│   │   ├── kage-core-router/         # Router resiliente + Circuit Breaker + Failover
│   │   ├── kage-core-stt/            # Apple Speech, Whisper, Parakeet e APIs STT
│   │   ├── kage-core-diarization/    # Separação por canal + Voiceprints locais
│   │   ├── kage-core-storage/        # Layout Filesystem-First + SQLite FTS5 + trava cross-process + modo portátil
│   │   ├── kage-worker-protocol/     # Protocolo IPC binário do worker de STT (folha sem deps kage-*)
│   │   ├── kage-worker-stt/          # Worker encerrável de STT local (Whisper via IPC stdin/stdout)
│   │   └── kage-core-cli/            # CLI headless (`kage-core`)
│   └── modules/                      # ANEL EXTERNO — Módulos Consumidores Desacoplados
│       ├── kage-mod-llm/             # Clientes LLM BYOK (Anthropic, OpenAI, Gemini, Ollama) sobre o Router
│       ├── kage-mod-summarizer/      # Fusão notas manuais + transcrição + templates MiniJinja
│       ├── kage-mod-converter/       # Markdown AST -> Typst PDF (worker isolado) / docx-rs / HTML / SRT / TXT
│       ├── kage-mod-scheduler/       # Agendamento cron + catch-up + exportação incremental
│       ├── kage-mod-calendar/        # EventKit, Google, Outlook, iCloud CalDAV e .ics
│       ├── kage-mod-voice-studio/    # TTS ONNX leve + Sidecar Voicebox + Timeline Histórias
│       ├── kage-mod-dictation/       # Ditado global reutilizando core-audio + core-stt
│       └── kage-mod-mcp/             # Servidor MCP embutido + API OpenAI-compatível
├── native/macos-bridge/              # Swift Package (KageMacFFI, Audio, Speech, EventKit, Stealth/HUD)
├── apps/
│   ├── cli/                          # CLI composta do Anel Externo (`kage`)
│   └── desktop/                      # Shell Tauri v2 + UI React/Vite/TS + HUD nativo Swift
├── templates/                        # Templates de resumo (.md) e PDF (.typ)
├── config/                           # Exemplo de configuração (`kage-koe.example.toml`)
├── scripts/                          # Setup local macOS (certificado self-signed TCC + build/install)
├── docs/                             # Relatório Mestre, ADRs (0001–0009), RFCs (01–08) e handoff
└── .agents/                          # Agentes, skills e regras selecionados de sogo-agent-platform
```

---

## Pré-requisitos (macOS — Prioridade #1)

```bash
# 1. Instalar Rust toolchain (caso ainda não instalado)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# 2. (Opcional) Instalar just para automação de tarefas
brew install just

# 3. Criar certificado local self-signed para manter permissões TCC permanentes ($0)
./scripts/setup-macos-codesign.sh
```

## Comandos Rápidos

```bash
# Verificar apenas o Core isoladamente e as fronteiras hexagonais
just test-core
./scripts/verify-boundaries.sh

# Verificar todo o workspace Rust e o app desktop (fora do workspace)
cargo check --workspace
just lint-desktop
just test-desktop

# Montar e instalar o bundle completo KageKoe.app (macOS)
just build-macos
just install-macos

# Rodar a CLI headless do Core
cargo run -p kage-core-cli -- --help
```

## Documentação e Próximos Passos

- **Estado Vivo do Repositório:** [MEMORY.md](MEMORY.md)
- **Relatório Mestre Completo:** [docs/architecture/00-master-architecture-report.md](docs/architecture/00-master-architecture-report.md)
- **ADRs (`ADR-0001`–`ADR-0009`):** [docs/adrs/](docs/adrs/) (inclui benchmark comparativo e cobertura em [ADR-0009](docs/adrs/0009-competitive-benchmark-and-feature-coverage.md))
- **RFCs (`01`–`08`):** [docs/rfcs/README.md](docs/rfcs/README.md)
- **Guia de Testes e Aceite em Hardware:** [docs/handoff/como-testar.md](docs/handoff/como-testar.md)
- **Agentes & Skills Configurados:** [.agents/README.md](.agents/README.md)
