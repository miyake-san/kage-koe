# ADR-0009: Benchmark Comparativo (TypeWhisper, VoiceInk, Voicebox, Humla, Anarlog) e Decisões de Cobertura de Recursos do kage-koe

- **Status:** Aceito *(deliberação do mantenedor em 2026-12-30: A, B1–B4 e gatilho do shell aprovados; C adiado pós-Marco 4; D confirmado como rejeitado)*
- **Data:** 2026-12-30
- **Origem / Relacionados:** [Relatório Mestre](../architecture/00-master-architecture-report.md), [RFC 01](../rfcs/01-audio-stealth.md)–[RFC 08](../rfcs/08-workflows.md), [ADR-0001](0001-rust-tauri-hexagonal-core.md)–[ADR-0008](0008-hybrid-calendar-integration.md), [plano-app.md](../handoff/plano-app.md), [AGENTS.md](../../AGENTS.md)

---

## 1. Contexto e Motivação

O benchmark inicial do `kage-koe` ([`00-master-architecture-report.md`](../architecture/00-master-architecture-report.md) §1) foi elaborado em **2026-12-04** com foco em Biscotti, Humla, Voicebox, Anarlog e Meetily, antes do fechamento do Marco 0 e da integração dos lotes 4–12 da Onda 2.

Em **2026-12-30**, uma varredura paralela diretamente nos repositórios upstream (`gh api`, árvores de código, READMEs, changelogs e ativos visuais) revelou evoluções estruturais relevantes nos 5 projetos de referência:

- **Anarlog** (`fastrepl/anarlog`, ex-Hyprnote/char) reescreveu o desktop na versão **2.0** em **Rust + GPUI** (eliminando Tauri/WebView: 52,2 MiB idle e 248,7 ms de cold launch no macOS), adicionou `anarlog-meeting-capture` (Core Audio Process Tap isolado), briefs automáticos pré-reunião, `Pending Proposals` no MCP com diff unificado, MDM fail-closed e câmera virtual opt-in.
- **Humla** (`michaelwilhelmsen/humla`) migrou para **Core Audio Process Tap** no macOS 14.2+, incorporou cancelamento de eco acústico real (`echo-live` / `echo-probe`), diarização offline com **NVIDIA Nemotron-3** (+ fallback `pyannote community-1`), modo **Clean | Verbatim** com guardas anti-alteração de negações/números, chat agêntico com busca híbrida RRF e servidor MCP somente-leitura (`rmcp`).
- **Voicebox** (`jamiepine/voicebox`) evoluiu para um hub bidirecional de Voice I/O (**9 motores TTS + 1 experimental**, `LuxTTS` 48 kHz ~150× RT CPU, `Chatterbox Turbo` com tags paralinguísticas, `Voice Personalities`, efeitos DSP), ditado global via crate própria `keytap` com upgrade PTT→Toggle, vínculo de voz por cliente MCP (`X-Voicebox-Client-Id`) e pipeline de dublagem de vídeo (preview).
- **TypeWhisper** (`TypeWhisper/typewhisper-mac`) consolidou um ecossistema de **~55+ plugins** (`.bundle`), LID on-device ultraleve (`TypeWhisperEar`, Core ML 18 MB), `DictationSpeechGate` (`SoundAnalysis`), OCR de tela on-device (`Vision`), `Ask History` com citações, `Authenticated Provider CLIs` (Codex/Claude/OpenCode/Antigravity sem API key), `Notch Indicator`, `Live Subtitles` com tradução via Apple Translate e `Remote Link` via Bonjour.
- **VoiceInk** (`Beingpax/VoiceInk`) amadureceu o ditado macOS com **`VoiceInk Refine`** via serviço **XPC + MLX** (descarregando memória GPU após uso), **Notch Recorder** dinâmico em 3 estágios, **Modes** multissinal (App + URL em 15 navegadores + palavra-gatilho falada), **Dictionary Auto-Learn** por observação AX pós-colagem, `Direct Typing` / `Remote Desktop Typing` e pós-processamento via CLIs locais.

**Objetivo desta ADR:** documentar de forma objetiva e auditável **o que o `kage-koe` já implementa, o que já está especificado em RFC/ADR, o que está parcial e o que realmente falta**, registrando também as referências visuais verificadas (HTTP 200) das interfaces e propondo decisões explícitas (manter, incorporar por marco, adiar ou rejeitar) sem violar as invariantes de [`AGENTS.md`](../../AGENTS.md) (fronteira hexagonal, stealth, persistência anti-perda e clean-room de licenças).

---

## 2. Panorama Comparativo dos 5 Projetos e do `kage-koe` (2026-12-30)

| Projeto | Estrelas / Última Release | Stack Principal | Plataformas | Licença & Alerta Clean-Room | Foco Primário |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **[TypeWhisper](https://github.com/TypeWhisper/typewhisper-mac)** (`TypeWhisper/typewhisper-mac`) | 2.014★ / `v1.9.1` (2026-12-29) | Swift 6, SwiftUI, AppKit, SwiftData, SCK, Vision, SoundAnalysis, WhisperKit, FluidAudio, CrispASR, MLX, ONNX, `llama.cpp`, FoundationModels | macOS 14.0+ (Universal; extras no 15+/26+) | **GPL-3.0 + Comercial** (`LICENSE-COMMERCIAL.md`) ⚠️ *Apenas inspiração clean-room* | Ditado contextual system-wide + ecossistema ~55+ plugins + gravador de reuniões + Live Subtitles |
| **[VoiceInk](https://github.com/Beingpax/VoiceInk)** (`Beingpax/VoiceInk`) | 7.475★ / `v2.31` (2026-12-23) | Swift 6.2+, SwiftUI, AppKit, SwiftData, CoreAudio AUHAL, `whisper.cpp`, FluidAudio (CoreML), `Transcribe-cpp-swift`, MLX XPC (`VoiceInkRefineXPC`) | macOS 15.0+ (`arm64` p/ Refine; macOS 26 p/ Apple Speech) | **GPL-3.0 + Binário Pago** (Polar / `tryvoiceink.com`) ⚠️ *Apenas inspiração clean-room; não aceita PRs* | Ditado system-wide macOS com Modes contextuais, Notch Recorder dinâmico e Auto-Learn |
| **[Voicebox](https://github.com/jamiepine/voicebox)** (`jamiepine/voicebox`) | 64.117★ / `v0.7.3` (2026-12-11; `main` 2026-12-16) | Tauri 2 (Rust) + React 18/TS/Tailwind + FastAPI Python (MLX/PyTorch) + SQLite + FastMCP + `keytap` | macOS (Intel até 0.7.x), Win, Linux, Docker, Web SPA | **MIT (código) / GPL-3.0 (binários empacotados: `pedalboard`, `espeak-ng`, `phonemizer-fork`, etc.)** ⚠️ *Não acoplar deps GPL* | Estúdio de voz/clonagem/Stories DAW + ditado global bidirecional + MCP por cliente + dublagem (preview) |
| **[Humla](https://github.com/michaelwilhelmsen/humla)** (`michaelwilhelmsen/humla`) | 384★ / `v0.89.0` (2026-12-23) | Tauri 2 + Rust 1.94 (`rusqlite` FTS5, `whisper-rs`, `rmcp`, `krilla`, `echo-live`/`echo-probe`) + React 19/Tiptap 3 + Swift sidecars (Process Tap + FluidAudio ANE) | macOS 13+ (14+ Calendário; 14.2+ Process Tap) | **MIT** ✅ *(servidor Humla Cloud/PocketBase fechado)* | Notas de reunião zero-bot estilo Granola + AEC real + Nemotron-3 Diarization + Clean\|Verbatim + Chat agêntico + MCP read-only |
| **[Anarlog](https://github.com/fastrepl/anarlog)** (`fastrepl/anarlog`, ex-Hyprnote/char) | 15.429★ / `desktop_v2.0.22` (2026-12-30) | **Rust + GPUI** (desktop nativo), SQLite + Tantivy + ONNX + Typst 0.14.2, Swift helpers (`meeting-capture`, `camera-watermark`), React Native/Expo, watchOS | macOS 15+, Win/Linux Beta, iOS/Android, watchOS | **MIT (`crates/*`, app) + Comercial (`enterprise/**`)** ⚠️ *Nunca copiar `enterprise/**`* | Notas de reunião local-first + briefs pré-reunião + ditado Pro + CLI/MCP com Pending Proposals + Automations/CRM + E2EE sync |
| **`kage-koe`** (este repositório) | Marco 0 fechado; Lotes 1–13 (T01–T52) mergeados na `main` (PR #6 `b038219`); aceite essencial (§2x etapas 1–3) ✅ | Rust + Tauri v2 + SwiftPM particionado (`KageMacAudio`/`Speech`/`Stealth`/`Calendar`) + SQLite FTS5 + `typst`/`docx-rs` + Workers isolados (`kage-worker-stt`, `__pdf-worker`) | macOS 14.2+ *(Win/Linux previstos no Marco 3)* | Uso pessoal local-first (dependências permissivas; `Biscotti` e GPL estritamente *clean-room*) | Unificação hexagonal: Reuniões Stealth + Conversor Pure-Rust + Workflows + Calendários + Ditado + Voice Studio + MCP |

---

## 3. Matriz Completa de Cobertura de Recursos (`kage-koe` vs. os 5 Projetos)

**Legenda de status do `kage-koe`:**
- `✅ Impl.` — implementado no código atual (até Lote 12 / T50).
- `📐 RFC` — especificado em RFC/ADR (Marcos 1–4), ainda não implementado.
- `⚠️ Parcial` — implementado ou especificado em versão básica; projetos de referência vão além.
- `❌ Ausente` — lacuna real (nem implementado nem especificado).

*Colunas abreviadas:* **TW** = TypeWhisper · **VI** = VoiceInk · **VB** = Voicebox · **HU** = Humla · **AN** = Anarlog · **KK** = `kage-koe`.

### 3.1 Captura de Áudio, Anti-Perda e Stealth

| Recurso | TW | VI | VB | HU | AN | KK | Notas / Referência no `kage-koe` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| Core Audio Process Tap (sem pílula Screen Recording) | ❌ (SCK) | ❌ (só mic) | ❌ (SCK) | ✅ | ✅ | ✅ Impl. | `KageMacAudio` ABI v3, validado em hardware ([ADR-0002](0002-macos-core-audio-tap-and-stealth.md)) |
| Captura dual-track separada + relógio unificado | ⚠️ (mista/sep.) | ❌ | ❌ | ✅ | ✅ | ✅ Impl. | `[mic, sistema]`, T31/T38/T40 (segue entrada/saída padrão) |
| Gravação anti-crash `.wav.part` → FLAC verificado | ⚠️ (recov. 24h) | ❌ | ❌ | ⚠️ (WAV/M4A) | ✅ (diário) | ✅ Impl. | Invariante disco-primeiro (T24/T28), `audio_codec.rs` (`flacenc`+`claxon`) |
| Watchdog de silêncio TCC / zeros no meio da sessão | ❌ | ❌ | ❌ | ❌ | ❌ | ✅ Impl. | `TccSilenceWatchdog` (2 s inicial + 10 s contínuo, T42) |
| Cancelamento de eco acústico real (AEC MDF/GCC-PHAT) | ❌ | ❌ | ❌ | ✅ | ⚠️ (`crates/aec`) | ⚠️ Parcial | Hoje usa apenas *bleed gate* por fala inteira (`bleed.rs`, T16) |
| Detecção passiva de chamadas ad-hoc (mic/câmera) | ✅ (Pro) | ❌ | ❌ | ✅ | ✅ | ⚠️ Parcial | RFC 05 foca em calendário; falta monitor passivo de chamadas sem convite |
| `LSUIElement` / `ActivationPolicy::Accessory` | ✅ | ✅ (opc.) | ❌ | ✅ (tray) | ❌ | ✅ Impl. | `Info.plist` + T47 (`apps/desktop/src-tauri`) |
| Proteção anti-captura de janela (`sharingType=.none` / `WDA_EXCLUDEFROMCAPTURE` + Panic Hide + `ScreenShareWatcher`) | ⚠️ (`sharingType`) | ❌ | ❌ | ❌ | ❌ | ✅ Impl. | T48 (`KageMacStealth`) + T47 + T50 (único com defesa em camadas completa) |
| Prioridade de mic + ganho (+20 dB) + fallback Clamshell + Audio Ducking / Media Pause | ✅ | ✅ | ❌ | ❌ | ❌ | ❌ Ausente | `kage-core-audio` suporta `default`/`auto`/UID, sem ganho/ducking/clamshell |
| Câmera virtual com watermark de gravação | ❌ | ❌ | ❌ | ❌ | ✅ | ❌ Ausente | Rejeitado por conflitar com premissa stealth (ver §5D) |

### 3.2 STT, VAD e Motores de Transcrição

| Recurso | TW | VI | VB | HU | AN | KK | Notas / Referência no `kage-koe` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| Apple `SpeechAnalyzer` (macOS 26+) + legado `SFSpeechRecognizer` | ✅ (26+) | ✅ (26+) | ❌ | ❌ | ✅ (26+) | ✅ Impl. | `KageMacSpeech` ABI v3, `SequentialRecognizer` (T10/T22) |
| Whisper local em processo/worker isolado | ✅ (WhisperKit) | ✅ (in-proc) | ✅ (Python) | ✅ (in-proc) | ✅ (`whisper.cpp`) | ✅ Impl. | `kage-worker-stt` via IPC stdin/stdout, `idle_shutdown` (T17/T23/T26) |
| Parakeet TDT local (CoreML / ONNX) | ✅ (FluidAudio) | ✅ (FluidAudio) | ✅ (MLX/ONNX) | ✅ (ANE) | ✅ (Soniqo) | 📐 RFC | Previsto em `kage-worker-stt` no Marco 3 ([RFC 02](../rfcs/02-stt-diarization-router.md)) |
| Novos motores locais (Cohere Transcribe 2, Qwen3-ASR, Voxtral, Granite, GigaAM, SenseVoice) | ✅ | ✅ | ❌ | ⚠️ (NB-Whisper) | ❌ | ❌ Ausente | Avaliar pós-Marco 4 conforme necessidade de idiomas/RAM (§5C) |
| Cloud STT BYOK + failover / Circuit Breaker | ✅ (25+ cloud) | ✅ (13 cloud) | ❌ | ✅ (3+ custom) | ✅ (20+ BYOK) | ⚠️ Parcial | `ResilientRouter` + `CircuitBreaker` prontos (T05/T25); faltam adaptadores streaming Deepgram/Soniox/OpenAI/Gemini ([RFC 02](../rfcs/02-stt-diarization-router.md)) |
| Roteamento de STT por idioma + LID on-device leve (`TypeWhisperEar`) | ✅ (LID + roteamento) | ⚠️ (por Modo) | ❌ | ✅ (por idioma) | ⚠️ (manual) | ⚠️ Parcial | `kage-core` aceita `--lang-remote` (T16/T29); sem LID automático on-device |
| Silero VAD + classificador ruído/fala (`SoundAnalysis`) | ⚠️ (`SoundAnalysis`) | ✅ (Silero) | ❌ | ⚠️ (RMS) | ✅ (ONNX) | ⚠️ Parcial | Silero v5 + `EnergyVad` (T41) prontos; sem filtro de digitação/ruído `SoundAnalysis` |
| Guarda contra loops de decodificação + `prior_context` | ❌ | ❌ | ✅ (30s win.) | ✅ (~150 pal.) | ❌ | ❌ Ausente | Bom candidato de baixo custo para `kage-core-stt` (grupo B1) |
| Transcrição em lote (arquivos/vídeo/links `yt-dlp`/Watch Folder) | ✅ (tudo) | ✅ (áudio/vídeo) | ✅ (vídeo) | ✅ (áudio) | ✅ (upload) | ⚠️ Parcial | `kage-core transcribe` aceita WAV/FLAC e `--session` (T01/T18/T23); faltam MP4/MP3/Watch Folder |

### 3.3 Ditado Global e Injeção de Texto

| Recurso | TW | VI | VB | HU | AN | KK | Notas / Referência no `kage-koe` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| Hotkey global (PTT / Toggle / Híbrido / mod. isolado / mouse / PTT→Toggle com Space) | ✅ | ✅ | ✅ (`keytap`) | ❌ | ✅ (Pro) | ⚠️ Parcial | `kage-mod-dictation` ([RFC 03 §3.2.3](../rfcs/03-voice-studio-voicebox.md)) prevê PTT/Toggle; sem mod. isolado, mouse nem upgrade Space |
| Injeção segura (`SecureInput`, snapshot/restauração clipboard, fallback sem AX) | ✅ | ✅ | ✅ | ❌ | ✅ (Pro) | 📐 RFC | Especificado em RFC 03 §3.2.3 (Marco 4) |
| Métodos alternativos de inserção (`Direct Typing`, `Remote Desktop`, `AppleScript`) | ⚠️ (Chromium AX) | ✅ (4 modos) | ❌ | ❌ | ⚠️ (Wayland/AT) | ❌ Ausente | Candidato ao grupo B4 (essencial para VMs/terminais) |
| Context-Aware Modes (App + URL de navegador + palavra-gatilho falada) | ✅ | ✅ | ❌ | ❌ | ❌ | ❌ Ausente | Candidato ao grupo B4 (reutilizando `kage-core-router`) |
| Variáveis de contexto (`{{selected_text}}`, `{{clipboard_context}}`, `{{screen_context}}` OCR Vision) | ✅ (OCR Vision) | ✅ (OCR Vision) | ❌ | ❌ | ❌ | ❌ Ausente | Candidato opt-in ao grupo B4 (descartando imagem da tela em memória) |
| Dicionário literal/Regex + Snippets (`{{DATE}}`/`{{TIME}}`/`{{CLIPBOARD}}`) + Auto-Learn via AX | ✅ (Regex+Snippets) | ✅ (Auto-Learn) | ❌ | ⚠️ (soundalikes) | ⚠️ (vocab) | ⚠️ Parcial | Apenas tabela `glossary_terms` na RFC 07 / `hotwords` no STT |
| Pós-processamento determinístico (filler words, números, pontuação falada, Smart Punctuation, Auto Send) | ✅ | ✅ | ⚠️ (cleanup) | ⚠️ (Clean) | ❌ | ❌ Ausente | Candidato ao grupo B4 |
| `Undo Last Dictation`, `Restore Raw Transcript`, `Dictation Recovery` (24h) | ✅ | ⚠️ (reproc.) | ⚠️ (Copy last) | ❌ | ⚠️ (Copy last) | ❌ Ausente | Candidato ao grupo B4 |
| LLM local ultraleve isolado p/ ditado (`VoiceInk Refine XPC` / `Qwen3 0.6B`) | ✅ (MLX/`llama.cpp`) | ✅ (XPC/MLX) | ✅ (Qwen3) | ❌ | ❌ | 📐 RFC | Arquitetura de worker/sidecar isolado já coberta pelo [ADR-0006](0006-unified-model-router-and-worker-isolation.md) |
| Assistente conversacional no overlay | ⚠️ (PromptPalette) | ✅ (Assistant) | ❌ | ❌ | ❌ | ❌ Ausente | Opcional pós-Marco 4 |

### 3.4 Pós-Processamento de Reuniões, LLM e Workflows

| Recurso | TW | VI | VB | HU | AN | KK | Notas / Referência no `kage-koe` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| Fusão estilo Granola (notas manuais > transcrição) | ❌ | ❌ | ❌ | ✅ | ✅ | ✅ Impl. | `kage-mod-summarizer` (T07/T15) |
| Templates editáveis (`MiniJinja` + frontmatter YAML) | ✅ (Workflows) | ✅ (Modes) | ❌ | ✅ (6 presets) | ✅ | ✅ Impl. | `kage-mod-summarizer` (T07) |
| Transcrição `Clean \| Verbatim` com guardas anti-alteração (negações/números) | ❌ | ❌ | ⚠️ (cleanup) | ✅ | ❌ | ❌ Ausente | Candidato de alto valor no grupo B2 |
| Geração automática de título pós-sessão | ❌ | ❌ | ❌ | ✅ | ✅ | ❌ Ausente | Candidato no grupo B1 |
| Briefs automáticos pré-reunião | ❌ | ❌ | ❌ | ❌ | ✅ | ❌ Ausente | Candidato no grupo B2 (reutilizando `kage-mod-calendar` + `summarizer` + RFC 08) |
| Cadeia de fallback LLM (`ResilientRouter` + `AirGappedLocalOnly`) | ✅ | ⚠️ (1 por Modo) | ⚠️ (1 BYO) | ⚠️ (1 por uso) | ✅ (Cloud Auto) | ✅ Impl. | `kage-core-router` + `kage-mod-llm` (Anthropic/OpenAI/Gemini/Ollama, T05/T15/T25) |
| LLMs locais (Ollama / MLX / `llama.cpp` / Apple Intelligence `FoundationModels`) | ✅ (todos) | ✅ (Ollama+MLX) | ✅ (Qwen3/BYO) | ✅ (Ollama/OAI) | ✅ (Ollama/LM/FM) | ⚠️ Parcial | Ollama implementado (T15); faltam `Apple Intelligence` (`FoundationModels`) e MLX/`llama.cpp` |
| Reuso de CLIs autenticadas (`claude`, `codex`, `copilot`, `antigravity-acp`) | ✅ | ✅ | ❌ | ✅ (Copilot CLI) | ✅ (Antigravity+) | ❌ Ausente | Excelente ganho pessoal (zero API key extra) — grupo B2 |
| Workflows declarativos encadeados (cron, pós-sessão, tag, calendário) | ✅ (Obsidian/Linear) | ⚠️ (shell cmd) | ❌ | ⚠️ (webhook) | ✅ (Pro CRM+) | 📐 RFC | [RFC 08](../rfcs/08-workflows.md) aceita (A2), sobre `pipeline_jobs`; motor ainda não implementado |

### 3.5 Diarização, Memória e Chat Agêntico

| Recurso | TW | VI | VB | HU | AN | KK | Notas / Referência no `kage-koe` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| Canal físico determinístico ("Você" vs "Remoto") | ✅ | ❌ | ❌ | ✅ | ✅ | ✅ Impl. | `AudioChannelSource::{LocalMic, SystemAudio}` |
| Diarização offline multi-falante (pyannote / WeSpeaker / Nemotron-3) | ✅ (pyannote) | ❌ | ❌ | ✅ (Nemotron-3+) | ✅ (WeSpeaker) | 📐 RFC | Stub `kage-core-diarization`; Marco 3 ([RFC 02](../rfcs/02-stt-diarization-router.md)) |
| Memória persistente de *voiceprints* entre reuniões | ✅ (Premium) | ❌ | ❌ | ❌ (ADR-0002) | ✅ | 📐 RFC | `voiceprints` + `SqliteVoiceprintStore` (Marco 3, [RFC 07](../rfcs/07-master-blueprint.md)) |
| Workspace pós-reunião de falantes (merge/split/"This is me"/Apply to all) | ✅ | ❌ | ❌ | ✅ (inline) | ✅ | ❌ Ausente | Candidato no grupo B3 |
| Busca lexical local ultrarrápida (`FTS5` / Tantivy) | ✅ | ⚠️ (SwiftData) | ❌ | ✅ (FTS5) | ✅ (Tantivy) | ✅ Impl. | `index.sqlite` FTS5, mediana **37,4 µs** (T06) |
| Busca híbrida semântica (`sqlite-vec` RRF) | ⚠️ (OpenAI Vec) | ❌ | ❌ | ✅ (RRF) | ⚠️ (Tantivy) | 📐 RFC | `transcript_vec` no Marco 3 ([RFC 07](../rfcs/07-master-blueprint.md) §3.3) |
| Chat agêntico nativo com citações clicáveis por timestamp (`Ask History`) | ✅ (Premium) | ❌ | ❌ | ✅ (nota/pasta) | ✅ (dock chat) | ❌ Ausente | Citado no Relatório Mestre §1.2, mas fora das RFCs 01–08 — grupo B3 |
| Memória persistente de fatos / CRM de contatos | ✅ (3 backends) | ❌ | ❌ | ❌ | ✅ (CRM) | ❌ Ausente | CRM externo rejeitado (§5D); fatos pessoais ficam pós-Marco 4 |

### 3.6 Voice Studio, TTS, Histórias e Dublagem

| Recurso | TW | VI | VB | HU | AN | KK | Notas / Referência no `kage-koe` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| Tier A TTS leve ONNX (`Kokoro-82M`, zero Python) | ⚠️ (Supertonic) | ❌ | ⚠️ (Python) | ❌ | ❌ | 📐 RFC | [RFC 03](../rfcs/03-voice-studio-voicebox.md) (Marco 4) |
| Tier B multi-engine (`Qwen3-TTS`, `VoiceDesign`, `Chatterbox`, `OmniVoice`, `HumeAI TADA`) | ❌ | ❌ | ✅ | ❌ | ❌ | 📐 RFC | Sidecar `uv` isolado sob demanda ([RFC 03](../rfcs/03-voice-studio-voicebox.md), Marco 4) |
| Novos engines (`LuxTTS` 48kHz 150× RT CPU, `Chatterbox Turbo` paraling., `ZONOS3-Mini`) | ❌ | ❌ | ✅ | ❌ | ❌ | ❌ Ausente | Candidatos para revisão da RFC 03 (grupo B4) |
| Clonagem zero-shot ~10 s com auto-transcrição via Core STT | ❌ | ❌ | ✅ | ❌ | ❌ | 📐 RFC | [RFC 03 §3.2.1](../rfcs/03-voice-studio-voicebox.md) (Marco 4) |
| `Voice Personalities` (`Compose` / `Speak in character`) | ❌ | ❌ | ✅ | ❌ | ❌ | ❌ Ausente | Candidato no grupo B4 |
| Efeitos DSP de áudio (Pitch/Reverb/Delay/Compressor/EQ) | ❌ | ❌ | ✅ (`pedalboard` GPL) | ❌ | ❌ | ❌ Ausente | Se adotado (B4), implementar em **Rust puro** (evitar `pedalboard` GPL-3.0) |
| Timeline Multi-Track + MP3/M4B com capítulos + Meeting-to-Podcast | ❌ | ❌ | ✅ (Stories) | ❌ | ❌ | 📐 RFC | [RFC 03 §3.4](../rfcs/03-voice-studio-voicebox.md) (Marco 4) |
| "Play as voice" / promoção de captura para amostra de clone | ❌ | ❌ | ✅ | ❌ | ❌ | ❌ Ausente | Candidato simples no grupo B4 |
| Pipeline de Dublagem de vídeo (UVR + tradução + autofit + MP4) | ❌ | ❌ | ✅ (preview) | ❌ | ❌ | ❌ Ausente | Adiar pós-Marco 4 (§5C) |

### 3.7 Integrações, Exportação, Armazenamento e MCP

| Recurso | TW | VI | VB | HU | AN | KK | Notas / Referência no `kage-koe` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| Filesystem-First legível (Obsidian/Finder) + índice SQLite WAL | ⚠️ (export Obs.) | ❌ (SwiftData) | ❌ (SQLite) | ⚠️ (SQLite+JSONL) | ⚠️ (SQLite+Tantivy) | ✅ Impl. | `~/Meetings/` + `index.sqlite` + `recover_on_startup` + trava T52 |
| Criptografia opt-in (`age` streaming + SQLCipher) + `SecretVault` | ⚠️ (Keychain) | ⚠️ (Keychain) | ⚠️ (redação log) | ⚠️ (Keychain) | ⚠️ (E2EE sync) | ⚠️ Parcial | `OsKeyringVault` + `PortableAgeVault` prontos (T11); `age`/SQLCipher de sessão no Marco 4 |
| Conversor Pure-Rust PDF (`Typst` em worker isolado) | ❌ | ❌ | ❌ | ⚠️ (`krilla`) | ✅ (`Typst` 0.14.2) | ✅ Impl. | `typst 0.15.1` + `kage __pdf-worker` (timeout 30s, 1 GiB, T04/T13/T21) |
| Conversor Pure-Rust DOCX (`docx-rs`) + HTML/TXT/SRT/VTT | ⚠️ (TXT/SRT/VTT) | ⚠️ (CSV) | ⚠️ (TXT/JSON/SRT/VTT) | ⚠️ (MD/TXT/PDF) | ⚠️ (PDF/MD/TXT/Org) | ✅ Impl. | `kage convert` (T03/T13/T27) — **único com DOCX nativo Pure-Rust** |
| Agendador cron + catch-up coalescido + SHA-256 incremental + LaunchAgent | ⚠️ (Watch Folder) | ❌ | ❌ | ❌ | ⚠️ (Automations) | ⚠️ Parcial | `kage-mod-scheduler` pronto (T08/T14); faltam laço executor e `LaunchAgent` |
| Calendários (EventKit + Google/Outlook PKCE + CalDAV + `.ics`) | ⚠️ (EventKit Pro) | ❌ | ❌ | ⚠️ (EventKit) | ⚠️ (Apple+GCal+Out.) | ⚠️ Parcial | `kage-mod-calendar` tem RRULE/fusos/links/dedup/`.ics` (T09); faltam EventKit/OAuth/CalDAV (Marco 3) |
| Servidor MCP local (`stdio` + Streamable HTTP) + API OpenAI-compatível | ⚠️ (MCP client) | ❌ | ✅ (`FastMCP`) | ⚠️ (stdio r/o) | ✅ (`anarlog mcp`) | 📐 RFC | `kage-mod-mcp` (`axum` + `rmcp`, 10 tools, Marco 4) |
| **MCP Pending Proposals** (diff humano) + escopo `--meeting <id>` | ❌ | ❌ | ❌ | ❌ | ✅ | ❌ Ausente | Forte ganho de segurança anti-destruição em `kage-mod-mcp` (grupo B3) |
| Vinculação de voz por cliente MCP (`X-*-Client-Id`) | ❌ | ❌ | ✅ | ❌ | ❌ | ❌ Ausente | Candidato no grupo B4 |
| Webhooks locais com HMAC-SHA256 | ✅ (plugin) | ❌ | ❌ | ✅ (manual) | ✅ (64 hooks) | 📐 RFC | Definido na [RFC 08 §6](../rfcs/08-workflows.md) (`X-Kage-Signature`) |
| Deep links (`kage://`) & Apple Shortcuts / App Intents | ⚠️ (Raycast/Finder) | ✅ (App Intents) | ❌ | ✅ (`humla://`) | ✅ (`anarlog://`) | ❌ Ausente | Candidato no grupo B3 |
| Importação de apps terceiros (Granola, Otter, Fireflies, Zoom, Teams, SRT/VTT) | ⚠️ (CSV/Wispr/Handy) | ❌ | ❌ | ❌ | ✅ (15+ fontes) | ❌ Ausente | Candidato no grupo B3 |
| Sync multi-dispositivo E2EE / PocketBase / Remote Link Bonjour / MDM | ⚠️ (iCloud+Bonjour+MDM) | ⚠️ (iCloud dict.) | ⚠️ (Docker/LAN) | ⚠️ (PocketBase+MDM) | ✅ (E2EE+MDM) | ❌ Ausente | Fora do escopo pessoal; sync via pastas (iCloud/Syncthing) e LAN opcional na RFC 03 (§5D) |

### 3.8 UI/UX, Overlays e Arquitetura de Shell

| Recurso | TW | VI | VB | HU | AN | KK | Notas / Referência no `kage-koe` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :--- |
| Shell desktop | SwiftUI nativo | SwiftUI nativo | Tauri v2 + React | Tauri v2 + React | **Rust + GPUI** | Tauri v2 + React | Manter Tauri v2 + HUD Swift no Marco 1; gatilho de revisão na §6 |
| HUD nativo `NSPanel` não-ativável com legendas ao vivo | ✅ | ✅ | ✅ (pílula) | ❌ | ✅ (floating bar) | ✅ Impl. | `KageMacStealth` + `CaptionView.swift` + `caption.rs` (T48/T50) |
| Tradução de legendas ao vivo (Apple Translate, macOS 15+) | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ Ausente | Candidato opt-in no grupo B2 |
| Notch Indicator no entalhe do MacBook | ✅ | ✅ | ❌ | ❌ | ❌ | ❌ Ausente | Opcional no grupo B4 (avaliar risco stealth em tela cheia) |
| Pílula bidirecional (ditado + agente falando) | ❌ | ❌ | ✅ | ❌ | ❌ | ❌ Ausente | Avaliar ao implementar `kage-mod-dictation` + `voice-studio` |
| Command Palette (`⌘K`) | ❌ | ⚠️ (`⌘F` sidebar) | ✅ | ✅ (`⌘K`) | ❌ | ❌ Ausente | Útil para evolução pós-T49 da UI React |
| Onboarding / `SetupWizard` + guia visual de permissões TCC | ✅ | ✅ | ✅ | ✅ | ✅ | ❌ Ausente | Recomenda-se evoluir pós-aceite T51 |
| Estatísticas / Insights / Widgets macOS | ✅ (WidgetKit) | ✅ (Wrapped) | ❌ | ❌ | ✅ (badges) | ❌ Ausente | Adiar pós-Marco 4 (§5C) |
| Captura de chat da reunião via Accessibility | ❌ | ❌ | ❌ | ❌ | ✅ (macOS/Linux) | ❌ Ausente | Adiar pós-Marco 4 (§5C) |
| Apps Mobile (iOS/Android) e watchOS | ⚠️ (iOS comp.) | ❌ | ❌ | ❌ | ✅ | ❌ Ausente | Fora do escopo (§5D) |

---

## 4. Perfis Resumidos e Galeria Visual de Interfaces (URLs Verificadas em 2026-12-30)

Todas as **34 URLs** abaixo foram testadas e confirmaram **HTTP 200** em 2026-12-30. Nenhuma imagem binária foi copiada para o repositório Git. *(O link de onboarding do Humla `fdb8b770-edb5-4962-a6d6-7b7cc6de0ca1` retornou HTTP 404 e foi excluído.)*

### 4.1 TypeWhisper (`TypeWhisper/typewhisper-mac`)
- **Posicionamento:** Ditado system-wide + gravador de reuniões + hub modular de ~55+ plugins para macOS (local-first com nuvem opcional).
- **Diferenciais únicos:** `TypeWhisperEar` (Core ML 18 MB, 117 idiomas, ~14 ms), `DictationSpeechGate` (`SoundAnalysis`), `Authenticated Provider CLIs` (Codex/Claude/OpenCode/Antigravity), `Ask History`, `Live Subtitles` com Apple Translate e `Remote Link` via Bonjour.
- **Limitações / Licença:** Usa `ScreenCaptureKit` (não Process Tap); recursos Premium (`Ask History`, automação de calendário, voiceprints) exigem licença comercial; dual **GPL-3.0 + Comercial** (*apenas inspiração clean-room*).
- **Referências visuais (8 URLs HTTP 200):**
  1. [Home Dashboard](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/home.png) — painel inicial com estatísticas, atividade e setup guiado.
     ![TypeWhisper Home Dashboard](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/home.png)
  2. [Active Dictation Indicator](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/indicator.png) — indicador flutuante de ditado ativo sobre apps do macOS.
     ![TypeWhisper Active Dictation Indicator](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/indicator.png)
  3. [Notch Indicator](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/notch.png) — estilo Notch integrado ao entalhe do MacBook.
     ![TypeWhisper Notch Indicator](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/notch.png)
  4. [Workflows](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/workflows.png) — regras por app, site, atalho ou fallback com cadeia de LLMs.
     ![TypeWhisper Workflows](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/workflows.png)
  5. [Recorder](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/recorder.png) — gravador de reuniões com captura dual-stream e vínculo de calendário.
     ![TypeWhisper Recorder](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/recorder.png)
  6. [History](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/history.png) — histórico pesquisável com contexto do app e edição inline.
     ![TypeWhisper History](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/history.png)
  7. [Plugin Settings](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/plugins.png) — marketplace/configuração modular de motores STT, LLMs e ações.
     ![TypeWhisper Plugin Settings](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/plugins.png)
  8. [Premium Calendar Automation](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/premium-calendar.png) — automação de reuniões e calendário (EventKit).
     ![TypeWhisper Premium Calendar Automation](https://raw.githubusercontent.com/TypeWhisper/typewhisper-mac/main/.github/screenshots/premium-calendar.png)

### 4.2 VoiceInk (`Beingpax/VoiceInk`)
- **Posicionamento:** Alternativa open-source macOS nativa a Superwhisper/Wispr Flow, focada em ditado veloz, privado e contextual.
- **Diferenciais únicos:** `VoiceInk Refine` via XPC + MLX (descarregamento explícito de GPU), `Notch Recorder` em 3 estágios, `Modes` multissinal (App + URL em 15 navegadores + palavra-gatilho), `Dictionary Auto-Learn` via Accessibility API, `Direct Typing` / `Remote Desktop Typing` e `Local CLI Enhancement`.
- **Limitações / Licença:** Exclusivo macOS 15+, sem captura de áudio de sistema, sem diarização e sem MCP/calendários; **GPL-3.0 + binário pago** via Polar (*apenas inspiração clean-room; repositório não aceita PRs*).
- **Referências visuais (8 URLs HTTP 200):**
  1. [VoiceInk macOS App Overview](https://github.com/user-attachments/assets/12367379-83e7-48a6-b52c-4488a6a04bba) — banner principal do app no README.
     ![VoiceInk macOS App Overview](https://github.com/user-attachments/assets/12367379-83e7-48a6-b52c-4488a6a04bba)
  2. [VoiceInk Social Preview Banner](https://tryvoiceink.com/social-preview.png) — preview oficial do produto em `tryvoiceink.com`.
     ![VoiceInk Social Preview Banner](https://tryvoiceink.com/social-preview.png)
  3. [Dashboard Insights View (v2.30)](https://github.com/user-attachments/assets/014b9379-9223-49fe-b4ba-dc19ecc2f3e0) — métricas de palavras ditadas, WPM e tempo economizado.
     ![VoiceInk Dashboard Insights View](https://github.com/user-attachments/assets/014b9379-9223-49fe-b4ba-dc19ecc2f3e0)
  4. [Modes Editor — VoiceInk Refine V1](https://github.com/user-attachments/assets/cef09e53-4946-42da-81f6-4420ec87c5ab) — configuração de modo com modelo local XPC/MLX.
     ![VoiceInk Modes Editor Refine V1](https://github.com/user-attachments/assets/cef09e53-4946-42da-81f6-4420ec87c5ab)
  5. [Modes Editor — Cloud AI Enhancement](https://github.com/user-attachments/assets/dd25cb91-5c33-4a42-8e94-1c2056736dbd) — seleção de provedor cloud e prompt com variáveis de contexto.
     ![VoiceInk Modes Editor Cloud](https://github.com/user-attachments/assets/dd25cb91-5c33-4a42-8e94-1c2056736dbd)
  6. [AI Models Local Catalog](https://github.com/user-attachments/assets/812494fc-4dd6-43fd-a65c-3af81504332d) — catálogo local com tamanho em disco e RAM estimada.
     ![VoiceInk AI Models Local Catalog](https://github.com/user-attachments/assets/812494fc-4dd6-43fd-a65c-3af81504332d)
  7. [Dictionary & Vocabulary Sections](https://github.com/user-attachments/assets/556c41d5-d462-4ee2-801f-cb19e21ca67f) — vocabulário organizado por seções descritivas com drag-and-drop.
     ![VoiceInk Dictionary & Vocabulary Sections](https://github.com/user-attachments/assets/556c41d5-d462-4ee2-801f-cb19e21ca67f)
  8. [Notch Recorder Overlay](https://github.com/user-attachments/assets/07f629cd-97f1-4ab2-963d-c63ff02af1a4) — overlay expandido a partir do notch com medidor de áudio.
     ![VoiceInk Notch Recorder Overlay](https://github.com/user-attachments/assets/07f629cd-97f1-4ab2-963d-c63ff02af1a4)

### 4.3 Voicebox (`jamiepine/voicebox`)
- **Posicionamento:** Estúdio de voz AI local-first (Tauri + React + FastAPI) unificando clonagem/síntese multi-motor, timeline DAW de histórias, ditado global e hub de voz para agentes MCP.
- **Diferenciais únicos:** Loop bidirecional de Voice I/O, pílula compartilhada (ditado + fala de agente), vínculo de voz por cliente MCP (`X-Voicebox-Client-Id`), `keytap` com upgrade PTT→Toggle, 9+1 engines TTS (`LuxTTS`, `Chatterbox Turbo` paralinguístico, `Voice Personalities`), efeitos DSP e pipeline de dublagem (preview).
- **Limitações / Licença:** Sem diarização nem stealth; captura de sistema no macOS usa `ScreenCaptureKit`; código-fonte **MIT**, porém **binários empacotados são GPL-3.0** (`pedalboard`, `espeak-ng`, `phonemizer-fork`, `pykakasi`, `piper_phonemize`) — não acoplar essas bibliotecas. Pesos `OmniVoice` são CC-BY-NC.
- **Referências visuais (5 URLs HTTP 200):**
  1. [Voicebox App Screenshot 1](https://raw.githubusercontent.com/jamiepine/voicebox/main/.github/assets/app-screenshot-1.webp) — visão principal do estúdio de geração, perfis e player.
     ![Voicebox App Screenshot 1](https://raw.githubusercontent.com/jamiepine/voicebox/main/.github/assets/app-screenshot-1.webp)
  2. [Voicebox App Screenshot 2](https://raw.githubusercontent.com/jamiepine/voicebox/main/.github/assets/app-screenshot-2.webp) — fluxos adicionais do estúdio e histórico de gerações.
     ![Voicebox App Screenshot 2](https://raw.githubusercontent.com/jamiepine/voicebox/main/.github/assets/app-screenshot-2.webp)
  3. [Voicebox App Screenshot 3](https://raw.githubusercontent.com/jamiepine/voicebox/main/.github/assets/app-screenshot-3.webp) — recursos complementares de edição/estúdio.
     ![Voicebox App Screenshot 3](https://raw.githubusercontent.com/jamiepine/voicebox/main/.github/assets/app-screenshot-3.webp)
  4. [Voicebox App Screenshot (Overview)](https://raw.githubusercontent.com/jamiepine/voicebox/main/.github/assets/screenshot.webp) — visão geral do layout desktop.
     ![Voicebox App Screenshot Overview](https://raw.githubusercontent.com/jamiepine/voicebox/main/.github/assets/screenshot.webp)
  5. [Voicebox Website Open Graph Preview](https://voicebox.sh/og.webp) — preview oficial em `voicebox.sh`.
     ![Voicebox Open Graph Preview](https://voicebox.sh/og.webp)

### 4.4 Humla (`michaelwilhelmsen/humla`)
- **Posicionamento:** Notas de reunião zero-bot para macOS inspiradas no Granola, com Tauri v2 + Rust + React 19/Tiptap 3 + Swift sidecars.
- **Diferenciais únicos:** Process Tap (14.2+), cancelamento de eco acústico ao vivo e pós-gravação (`echo-live`/`echo-probe`), diarização offline **Nemotron-3** (+ `pyannote community-1`), **Clean | Verbatim** com guardas anti-alteração, roteamento por idioma + `fix_soundalikes`, chat agêntico com busca híbrida RRF e servidor `humla-mcp` read-only.
- **Limitações / Licença:** Exclusivo macOS (scripts Windows inexistentes na `main`, sem Linux); sem ditado global, sem Voice Studio, sem `sharingType = .none`; `keep_audio` desligado por padrão. Licença **MIT** no app (servidor Humla Cloud fechado).
- **Referências visuais (5 URLs HTTP 200):**
  1. [Editor de nota e resumo lado a lado](https://raw.githubusercontent.com/michaelwilhelmsen/humla/main/docs/screenshot-summary.png) — anotações manuais ao lado do resumo estruturado gerado por IA.
     ![Humla Editor e Resumo](https://raw.githubusercontent.com/michaelwilhelmsen/humla/main/docs/screenshot-summary.png)
  2. [Gravação com transcrição ao vivo](https://raw.githubusercontent.com/michaelwilhelmsen/humla/d6e4445/docs/screenshot-recording.png) — captura ativa com painel lateral de transcrição em tempo real.
     ![Humla Gravação ao Vivo](https://raw.githubusercontent.com/michaelwilhelmsen/humla/d6e4445/docs/screenshot-recording.png)
  3. [Biblioteca de notas (Home / Grid)](https://raw.githubusercontent.com/michaelwilhelmsen/humla/d6e4445/docs/screenshot-home.png) — grade de cards com barra lateral de pastas e busca.
     ![Humla Home Grid](https://raw.githubusercontent.com/michaelwilhelmsen/humla/d6e4445/docs/screenshot-home.png)
  4. [Banner principal (docs/og.png)](https://raw.githubusercontent.com/michaelwilhelmsen/humla/main/docs/og.png) — proposta visual local-first e sem bot.
     ![Humla Banner](https://raw.githubusercontent.com/michaelwilhelmsen/humla/main/docs/og.png)
  5. [Humla Docs OpenGraph Preview](https://humla.team/docs/opengraph-image?c30508bfa886609f) — imagem oficial da documentação em `humla.team/docs`.
     ![Humla Docs Preview](https://humla.team/docs/opengraph-image?c30508bfa886609f)

### 4.5 Anarlog (`fastrepl/anarlog`)
- **Posicionamento:** Bloco de notas com IA local-first e zero-bot para reuniões (ex-Hyprnote/char), com desktop 2.0 reescrito em **Rust + GPUI**, CLI/MCP, mobile e watchOS.
- **Diferenciais únicos:** Reescrita GPUI (248,7 ms cold launch / 52,2 MiB idle), `anarlog-meeting-capture` (Process Tap isolado + diário de eventos), **Briefs pré-reunião**, **Pending Proposals** no MCP com diff unificado + `--meeting ID`, integração `antigravity-acp`, `managed_settings.json` fail-closed (MDM) e câmera virtual `Anarlog Camera` (opt-in).
- **Limitações / Licença:** Win/Linux ainda em Beta; sem Voice Studio/TTS; sem flags `sharingType = .none`/`WDA_EXCLUDEFROMCAPTURE` documentadas. Camada comunitária **MIT**, porém `enterprise/**` é **comercial proprietária** (*nunca copiar*).
- **Referências visuais (8 URLs HTTP 200):**
  1. [Demo completa do Anarlog 2.0 (GIF)](https://raw.githubusercontent.com/fastrepl/anarlog/main/assets/readme/anarlog-2.0-demo.gif) — agenda, transcrição ao vivo e resumo no desktop nativo GPUI.
     ![Anarlog 2.0 Demo](https://raw.githubusercontent.com/fastrepl/anarlog/main/assets/readme/anarlog-2.0-demo.gif)
  2. [Settings → Voice e Intelligence](https://static.anarlog.so/changelog/desktop/2.0.17/models-471473125a48.png) — provedores, chaves e separação Voice vs Intelligence.
     ![Anarlog Models Settings](https://static.anarlog.so/changelog/desktop/2.0.17/models-471473125a48.png)
  3. [Barra inferior contextual (New / Record / Stop)](https://static.anarlog.so/changelog/desktop/2.0.17/bottom-bar-9bf057866d1f.png) — estados contextuais da barra de ação principal.
     ![Anarlog Bottom Bar](https://static.anarlog.so/changelog/desktop/2.0.17/bottom-bar-9bf057866d1f.png)
  4. [Home com reuniões e Scroll to top (GIF)](https://static.anarlog.so/changelog/desktop/2.0.19/home-3744fcccf249.gif) — lista de reuniões, pastas e transição de botão dinâmico.
     ![Anarlog Home](https://static.anarlog.so/changelog/desktop/2.0.19/home-3744fcccf249.gif)
  5. [Settings → Meetings (Briefs pré-reunião)](https://static.anarlog.so/changelog/desktop/2.0.18/briefs-591ccfb9addd.png) — opção de preparar brief automático antes das reuniões.
     ![Anarlog Pre-meeting Briefs](https://static.anarlog.so/changelog/desktop/2.0.18/briefs-591ccfb9addd.png)
  6. [Settings → Shortcuts](https://static.anarlog.so/changelog/desktop/2.0.18/shortcuts-6e2929060d27.png) — atalhos globais de ditado e gravação com keycaps.
     ![Anarlog Shortcuts](https://static.anarlog.so/changelog/desktop/2.0.18/shortcuts-6e2929060d27.png)
  7. [Resolução de conflitos multi-dispositivo](https://static.anarlog.so/changelog/desktop/2.0.18/versions-fae3620673ad.png) — banner e inspeção/restauração de versões concorrentes.
     ![Anarlog Version Conflicts](https://static.anarlog.so/changelog/desktop/2.0.18/versions-fae3620673ad.png)
  8. [Busca por participantes (GIF)](https://raw.githubusercontent.com/fastrepl/anarlog/main/.agents/skills/release-visuals/pilot/images/people.gif) — busca sob *People* retornando reuniões associadas.
     ![Anarlog People Search](https://raw.githubusercontent.com/fastrepl/anarlog/main/.agents/skills/release-visuals/pilot/images/people.gif)

---

## 5. Decisões Arquiteturais

### A. Diferenciais Inegociáveis do `kage-koe` (Manter e Proteger)

1. **Stealth em camadas (único entre os 6 projetos):** manter `AudioHardwareCreateProcessTap` (zero pílula Screen Recording) + `LSUIElement`/`ActivationPolicy::Accessory` + `sharingType=.none`/`WDA_EXCLUDEFROMCAPTURE` + operação headless por padrão + Panic Hide (`⌘⇧H`) + `ScreenShareWatcher` + HUD `NSPanel` nativo em Swift.
2. **Persistência anti-perda e soberania de dados:** manter gravação `.wav.part` síncrona antes da análise → conversão `audio.flac` verificada amostra a amostra, layout Filesystem-First (`~/Meetings/`), trava cross-process (T52), `age`/SQLCipher opt-in, modo portátil (`KAGE_KOE_DATA_DIR`) e certificado *self-signed* permanente para TCC.
3. **Conversor Pure-Rust sem dependências externas:** manter `typst 0.15.1` em processo worker isolado (`kage __pdf-worker`, timeout 30 s, 1 GiB) + `docx-rs` (`kage convert`). Nenhum dos 5 concorrentes oferece PDF + DOCX nativos em Rust puro.
4. **Shell Tauri v2 + HUD nativo Swift no Marco 1:** **não** migrar para GPUI agora. Os lotes 11–13 (T47–T52) já foram concluídos e mergeados na `main` (PR #6 `b038219`), com aceite essencial (§2x etapas 1–3) aprovado em 2026-12-30; trocar de framework agora jogaria fora código já validado sem medir o uso real. A migração só será reavaliada se o gatilho de revisão da §6 disparar.

### B. Lacunas Aprovadas para Incorporação no Roadmap (Clean-Room, Fronteira Hexagonal Intacta)

- **B1 — Áudio & Qualidade de Captura (Pós-Marco 1 / Início Marco 2–3):**
  - Evoluir o *bleed gate* (`bleed.rs`) para **AEC real** (cancelamento de eco adaptativo em `kage-core-audio`, antes do VAD/STT).
  - Adicionar **detecção passiva de chamadas ad-hoc** (uso de microfone por Zoom/Meet/Teams/Slack/browsers sem exigir evento de calendário) no anel externo (`apps/desktop` / `kage-mod-calendar`), apenas notificando/sugerindo sem gravar sem autorização ou regra explícita.
  - Adicionar **guarda contra loops de decodificação STT + `prior_context`** em `kage-core-stt`.
  - Adicionar **geração automática de título pós-sessão** em `kage-mod-summarizer`.

- **B2 — Inteligência de Reuniões, LLMs & HUD (Marco 2):**
  - Adicionar modo de transcrição **`Clean | Verbatim`** com guardas determinísticas anti-alteração de negações, números e proporção de palavras em `kage-mod-summarizer`.
  - Adicionar provedores LLM que **reaproveitam CLIs locais já autenticadas** (`claude`, `codex`, `copilot`, `antigravity-acp`) e **`Apple Intelligence` (`FoundationModels`, macOS 26+)** em `kage-mod-llm`, mantendo respeito estrito ao `PrivacyProfile`.
  - Adicionar **briefs automáticos pré-reunião** combinando `kage-mod-calendar` + `kage-mod-summarizer` + gatilho de workflow ([RFC 08](../rfcs/08-workflows.md)).
  - Avaliar **tradução opcional de legendas ao vivo** no HUD (`CaptionView.swift`) via Apple `Translation` (macOS 15+).

- **B3 — Diarização, Chat Agêntico & MCP Seguro (Marco 3):**
  - Formalizar **Chat Agêntico Nativo (`Ask History` / por sessão / por pasta)** sobre busca híbrida RRF (`FTS5` + `sqlite-vec`) com citações clicáveis por timestamp (estendendo `kage-core-storage` e `kage-mod-summarizer`/`kage-mod-mcp`).
  - Adicionar **Speaker Workspace** pós-reunião na UI (renomear, mesclar, dividir, *"This is me"*, *Apply to all*) e avaliar **NVIDIA Nemotron-3 Diarization** como opção junto de `pyannote`/`WeSpeaker` em worker isolado.
  - Adicionar **`Pending Proposals`** (`propose_summary_edit` / `propose_memo_edit` com diff humano antes de alterar notas) e escopo estrito **`--meeting <id>`** em `kage-mod-mcp`.
  - Adicionar **importador de mídia/histórico** (SRT/VTT/MP3/MP4 e exports Granola/Otter/Fireflies/Zoom), **deep links `kage://`** e **Apple Shortcuts / App Intents**.

- **B4 — Ditado Global Profissional & Voice Studio Atualizado (Marco 4):**
  - Expandir [RFC 03 §3.2.3](../rfcs/03-voice-studio-voicebox.md) (`kage-mod-dictation`) com: **Modes** por app/URL/palavra-gatilho; variáveis contextuais opt-in (`{{selected_text}}`, `{{clipboard_context}}`, `{{screen_context}}` via OCR Vision on-device sem persistir imagem); dicionário com substituições literal/Regex + Snippets dinâmicos (`{{DATE}}`/`{{TIME}}`/`{{CLIPBOARD}}`) + remoção de *filler words* + *Auto-Learn* opt-in; `Undo Last Dictation`, `Restore Raw Transcript` e *Dictation Recovery* (24 h); `Direct Typing` / `Remote Desktop Typing`; upgrade PTT→Toggle com `Space`; Audio Ducking / Media Pause e Notch Indicator opcional (avaliado contra requisitos de stealth).
  - Atualizar `kage-mod-voice-studio` ([RFC 03](../rfcs/03-voice-studio-voicebox.md)) com: motores **`LuxTTS`** e **`Chatterbox Turbo`** (paralinguístico), **`Voice Personalities`** (`Compose` / `Speak in character`), cadeia DSP de áudio em **Rust puro** (*nunca* `pedalboard` GPL-3.0), vínculo de voz por cliente MCP (`X-Kage-Client-Id`) e fluxo *"Play as voice"* / promoção de captura para amostra de clone.

### C. Itens Adiados para Avaliação Pós-Marco 4
- LID on-device ultraleve dedicado + novos motores STT (`Cohere Transcribe 2`, `Qwen3-ASR`, `Voxtral`, `Granite`, `GigaAM`).
- Pipeline de dublagem de vídeo (separação vocal UVR + tradução + autofit + MP4).
- Marketplace dinâmico de plugins `.bundle`.
- Widgets macOS (`WidgetKit`) e painel estatístico *Insights* / *Year Wrapped*.
- Captura de texto do chat da reunião via Accessibility API.

### D. Não-Objetivos Explícitos (Rejeitados)
- **Zero código GPL-3.0, comercial ou PolyForm:** nunca copiar código de TypeWhisper (GPL-3.0), VoiceInk (GPL-3.0), dependências binárias GPL do Voicebox (`pedalboard`, `espeak-ng`, `phonemizer-fork`, `pykakasi`, `piper_phonemize`), `Anarlog enterprise/**` (comercial) ou Biscotti (PolyForm Perimeter 1.0.1) — exclusivamente design *clean-room*.
- **Sem escopo corporativo/multi-tenant:** sem cloud SaaS própria, sem servidor MDM/Enterprise (`managed_settings.json`), sem integração CRM externa (HubSpot/Attio/Pipedrive) e sem apps mobile iOS/Android/watchOS (uso pessoal desktop local-first; sincronização eventual via pastas sincronizadas).
- **Sem regressões de stealth:** sem câmera virtual com watermark (`Anarlog Camera`) e sem trocar `AudioHardwareCreateProcessTap` por `ScreenCaptureKit`.

---

## 6. Consequências, Plano de Implementação, Verificação e Gatilhos de Revisão

### Consequências
- **Positivas:** o Marco 1 permanece focado e protegido contra *scope creep*; as lacunas competitivas reais (AEC, `Clean | Verbatim`, CLIs autenticadas, briefs, `Ask History`, `Pending Proposals`, ditado contextual) ficam ordenadas por marco sem quebrar o Core hexagonal nem contaminar licenças.
- **Trade-offs:** adiar GPUI mantém o custo de memória/startup da WKWebView do Tauri v2 até validação real em T51; reimplementar ideias em design *clean-room* (ex.: DSP em Rust puro, AEC, `Pending Proposals`) exige mais esforço inicial do que importar dependências prontas, mas preserva portabilidade, controle de segurança e licenciamento limpo.

### Plano de Implementação (Blocos Aprovados em 2026-12-30)

| Bloco | Marco | RFC(s) a Atualizar | Crates / Áreas Afetadas | Anel | Padrão & Teste de Aceite |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **B1** | Pós-M1 / M2 | RFC 01, RFC 02 | `kage-core-audio` (AEC), `kage-core-stt` (loop guard + `prior_context`), `kage-mod-summarizer` (título), `apps/desktop` / `kage-mod-calendar` (call detect) | Interno + Externo | AEC atrás de trait sem alocação RT; testes sintéticos com eco/loop; detector ad-hoc só emite evento/notificação |
| **B2** | Marco 2 | RFC 02, RFC 04, RFC 08 | `kage-mod-llm` (CLIs autenticadas + `FoundationModels`), `kage-mod-summarizer` (`Clean \| Verbatim` + briefs), `KageMacStealth` (Apple Translate opc.) | Externo | Guardas determinísticas rejeitam alteração de negação/número; `AirGappedLocalOnly` bloqueia CLIs externas quando exigido |
| **B3** | Marco 3 | RFC 02, RFC 03, RFC 05, RFC 07 | `kage-mod-mcp` (`Pending Proposals` + `--meeting <id>`), `kage-core-storage` (`sqlite-vec` RRF), `kage-core-diarization` (Nemotron-3/pyannote), `apps/desktop` (Speaker Workspace + `kage://` + App Intents), `apps/cli` (importador) | Interno (só trait/vec) + Externo | Teste MCP valida que `propose_*_edit` nunca muta `summary.md`/`notes.md` sem aprovação; RRF com citações verificáveis |
| **B4** | Marco 4 | RFC 03 | `kage-mod-dictation` (Modes, variáveis OCR opt-in, Regex/Snippets, Auto-Learn, Undo/Recovery, `Direct Typing`, PTT→Toggle Space, ducking), `kage-mod-voice-studio` (`LuxTTS`, `Chatterbox Turbo`, Personalities, DSP Rust puro, `X-Kage-Client-Id`, Play as voice) | Externo | Testes unitários com `MockAudioBackend`, `SecureInput` ativo e verificação de zero deps GPL-3.0 |

### Critérios de Verificação
- [x] Aprovação explícita do mantenedor na tabela de decisões abaixo (concluída em 2026-12-30) antes de alterar RFCs ou abrir tarefas em [`tarefas.md`](../handoff/tarefas.md).
- [ ] Para cada bloco implementado: `./scripts/verify-boundaries.sh` verde (nenhuma dependência de anel externo, `AppKit`, `EventKit` ou `rusqlite` indevido em `crates/core/*`).
- [ ] Para cada bloco implementado: `cargo test -p 'kage-core-*'` continua compilando e passando isoladamente.
- [ ] Auditoria de licenças (revisão de `Cargo.lock` / `uv.lock`) confirmando zero inclusão de código ou crates `GPL-3.0`, `PolyForm` ou código proprietário de `enterprise/**`.
- [ ] Medição real de RAM em idle e cold launch do `KageKoe.app` no aceite da tarefa `T51`.

### Gatilhos de Revisão (Revisit Triggers)
- **Shell nativo (Tauri v2 vs GPUI/SwiftUI):** se no aceite real da `T51` o `KageKoe.app` em idle exceder **350 MiB de RAM** ou apresentar **cold launch > 2 s**, abrir spike técnico comparando GPUI vs SwiftUI para a janela principal (mantendo `crates/core/*` intacto).
- **Antecipação do ditado (`kage-mod-dictation`):** se o uso diário do `kage-koe` exigir ditado contextual antes do Marco 4, antecipar B4 (parte ditado) para um **Marco 2.5**.
- **Licenciamento do Voice Studio:** antes de habilitar qualquer motor novo (ex.: `OmniVoice` CC-BY-NC), confirmar explicitamente no manifesto de download a licença dos pesos e do runtime.

### Registro de Deliberação do Mantenedor (2026-12-30)

| Decisão | Recomendação | Escolha do Mantenedor |
| :--- | :--- | :--- |
| **B1** — AEC real, detecção passiva de chamadas ad-hoc, loop guard + `prior_context`, título automático | Aprovar (pós-T51 / abertura M2) | ✅ Aprovado (2026-12-30) |
| **B2** — `Clean \| Verbatim`, CLIs LLM autenticadas + `FoundationModels`, briefs pré-reunião, Apple Translate no HUD | Aprovar (Marco 2) | ✅ Aprovado (2026-12-30) |
| **B3** — Chat agêntico `Ask History` (RRF), Speaker Workspace + Nemotron-3, MCP `Pending Proposals` + `--meeting`, importador + `kage://` + Shortcuts | Aprovar (Marco 3) | ✅ Aprovado (2026-12-30) |
| **B4** — Expansão de ditado (Modes, OCR Vision, Regex/Snippets, Auto-Learn, Undo/Recovery, `Direct Typing`, Space toggle, ducking) e Voice Studio (`LuxTTS`, `Chatterbox Turbo`, Personalities, DSP Rust puro, `X-Kage-Client-Id`, Play as voice) | Aprovar (Marco 4) | ✅ Aprovado (2026-12-30) |
| **C** — Novos STT/LID (`Cohere`/`Qwen3-ASR`/`Voxtral`/`TypeWhisperEar`), dublagem, plugins `.bundle`, Widgets/Insights, captura de chat de reunião | Adiar (pós-Marco 4) | ⏸️ Adiado pós-Marco 4 (2026-12-30) |
| **D** — Não-Objetivos (zero GPL/comercial/PolyForm, sem cloud/MDM/CRM/mobile/watchOS, sem watermark, sem regredir Process Tap) | Rejeitar (manter fora de escopo) | 🚫 Confirmado como rejeitado (2026-12-30) |
| **Shell (Tauri v2 vs GPUI)** — Manter Tauri v2 + HUD Swift no Marco 1 e reavaliar só se violar gatilho (`> 350 MiB` idle ou `> 2 s` launch na T51) | Aprovar | ✅ Aprovado (2026-12-30) |
