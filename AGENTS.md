# kage-koe (影声) — Agent Engineering Contract

## 1. Missão do Repositório
`kage-koe` é um aplicativo desktop **local-first, zero-bot e stealth** para captura de áudio, transcrição híbrida, resumos com templates, conversão universal de documentos (`Markdown → PDF/DOCX/+`), exportação agendada, integração de calendários e estúdio de voz (inspirado em Biscotti, Humla, Voicebox, Anarlog e Meetily).

- **Escopo:** uso pessoal nas máquinas do autor (prioridade **macOS**, multiplataforma Windows/Linux).
- **Instalação:** admin permitido para estabilidade de permissões (certificado *self-signed* persistente no Keychain do macOS), mantendo suporte opcional a modo portátil (`portable.mode` / `KAGE_KOE_DATA_DIR`).

## 2. Regra Arquitetural Inviolável — Fronteira do Core (Hexagonal / Baixo Acoplamento)

O repositório é dividido em **dois anéis estritamente separados**:

1. **Anel Interno — `crates/core/*` (Core Reutilizável):**
   - `kage-core-bus` (eventos de domínio, comandos e portas)
   - `kage-core-audio` (captura dual-track / mic-only + gravação contínua anti-crash)
   - `kage-core-vad` (Silero ONNX VAD)
   - `kage-core-router` (roteamento resiliente com Circuit Breaker e failover)
   - `kage-core-stt` (Apple Speech, Whisper, Parakeet, APIs cloud)
   - `kage-worker-protocol` (protocolo IPC do worker de STT: quadros, tipos e tetos; folha sem dependências `kage-*`)
   - `kage-worker-stt` (worker encerrável de STT local: Whisper via IPC stdin/stdout; o `whisper-rs` só entra com a feature `whisper`)
   - `kage-core-diarization` (canal físico + voiceprints locais)
   - `kage-core-storage` (pastas locais legíveis + índice SQLite FTS5)
   - `kage-core-cli` (binário headless reutilizando o Core)
   - **REGRA:** Nenhuma crate em `crates/core/*` pode depender de `crates/modules/*`, de Tauri, de UI, de motores PDF/DOCX, de calendários ou do Voice Studio. O Core deve sempre compilar e passar testes isoladamente (`cargo test -p 'kage-core-*'`).

2. **Anel Externo — `crates/modules/*` e `apps/desktop` (Módulos Consumidores):**
   - `kage-mod-summarizer`, `kage-mod-converter`, `kage-mod-scheduler`, `kage-mod-calendar`, `kage-mod-voice-studio`, `kage-mod-dictation`, `kage-mod-mcp`, `apps/desktop`.
   - Módulos consomem o Core via traits, `kage-core-bus` (Event Bus) ou leitura estruturada de `kage-core-storage`.
   - Falhas em qualquer módulo externo nunca podem interromper captura, transcrição ou gravação de áudio no Core.

## 3. Regras de Engenharia e Stealth
- **Zero-Bot & macOS Audio:** no macOS 14.2+, preferir `AudioHardwareCreateProcessTap` (`CATapDescription`) em vez de `ScreenCaptureKit` para evitar o indicador obrigatório de gravação de tela e capturar daemons de chamada.
- **Stealth:** manter `LSUIElement = true`, `ActivationPolicy::Accessory`, `set_content_protected(true)` (`WDA_EXCLUDEFROMCAPTURE` no Windows; `NSWindow.sharingType = .none` + `NSPanel` no macOS) e modo 100% headless via atalhos globais + *Panic Hide* / auto-hide para cobrir limitações do `ScreenCaptureKit` no macOS 15+/26.
- **Persistência Anti-Perda:** o áudio bruto deve ser persistido incrementalmente em disco *antes* de qualquer chamada a STT ou API externa. Concretamente: no laço de ingestão, cada bloco é escrito no `.wav.part` antes de ser entregue à análise (VAD/STT); o flush acontece em até 1 s e o fsync em até 5 s; e uma falha ou um pânico da análise nunca interrompe nem atrasa a gravação.
- **Isolamento de Memória:** modelos locais pesados (Whisper/Parakeet/LLMs/Voicebox) devem rodar em workers/sidecars encerráveis para devolver RAM/VRAM ao SO.
- **Licenciamento:** `Biscotti` usa PolyForm Perimeter 1.0.1 (não copiar código; apenas design *clean-room*). `Humla`, `Voicebox`, `Anarlog` (app) e `Meetily` (Community) são MIT.
- **Scripts:** todo shell script deve usar `set -euo pipefail` e ser idempotente. Nunca commitar credenciais, chaves de API, certificados privados (`.key`/`.p12`), gravações ou pesos de modelos.

## 4. Customizações de Agentes no Repositório
Consulte [.agents/README.md](.agents/README.md) para o inventário de agentes, skills e regras importados de `sogo-agent-platform`:
- `.agents/agents/` — especialistas de domínio (Rust `the-ironclad`, Python `the-pythonist`, `se-architect`, `planner`, `coder`, `reviewer`, etc.)
- `.agents/skills/` — skills auto-descobertas (`lang-rust`, `lang-typescript`, `rust-mcp-server-generator`, `create-rfc`, `adr-skill`, `docx-official`, `obsidian-meeting-notes`, etc.)
- `.agents/rules/` — regras ativas enxutas (Rust, Python, Performance, Context Engineering)
- `.agents/references/` — guias de referência extensos sob demanda (GitHub Actions CI/CD, AI Prompt Safety)

## 5. Documentação Canônica
- Relatório Mestre de Arquitetura: `docs/architecture/00-master-architecture-report.md`
- ADRs: `docs/adrs/`
- Prompts de RFCs Modulares (Fase 2): `docs/rfcs/`

## 6. Protocolo de Iteração (todo agente)
1. **Comece** lendo [`MEMORY.md`](MEMORY.md) (estado vivo, o que está em andamento, armadilhas) e pegue uma tarefa em [`docs/handoff/tarefas.md`](docs/handoff/tarefas.md).
2. **Termine** quando a tarefa cumprir o [DoD](docs/handoff/definition-of-done.md) (critérios de aceite + checagens verdes + commit local). **Pare** nas condições de bloqueio do DoD §3 (hardware/TCC, decisão do mantenedor, segredo, arquivo fora da área, mesmo erro após 3 tentativas).
3. **Atualize `MEMORY.md` ao fim de cada iteração** (estado, em andamento, diário). Em execução paralela, só o orquestrador edita `MEMORY.md` e os documentos compartilhados; subagentes devolvem as informações no relatório do DoD §4.
4. Push, PR e testes que pedem permissões do macOS são sempre do mantenedor.
