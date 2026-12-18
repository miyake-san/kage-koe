# Relatório Técnico de Pesquisa e Arquitetura (v2 — Decisões Travadas): Aplicativo Multiplataforma de Captura, Transcrição e Estúdio de Voz (Local-First)

> [!IMPORTANT]
> **Premissas Travadas do Projeto (Validadas pelo Usuário):**
> 1. **Escopo de Uso:** Exclusivamente pessoal (apenas nas suas próprias máquinas — prioridade **macOS**, com portabilidade para Windows e Linux).
> 2. **Instalação & Permissões:** Instalação com privilégios de **admin permitida** nas suas máquinas para eliminar atritos de TCC/permissões (com certificado *self-signed* persistente no Keychain do macOS, evitando reset de permissões a cada compilação sem precisar de conta paga Apple Developer), mantendo suporte opcional a execução portátil direta do binário.
> 3. **Stealth Máximo:** Invisível na reunião (zero-bot), invisível no **Dock** e **Cmd+Tab** (`LSUIElement`), e máxima proteção contra exposição em **compartilhamento de tela** (combinação em camadas + auto-hide/headless para cobrir inclusive as restrições do `ScreenCaptureKit` no macOS 15+/26).
> 4. **Arquitetura Estritamente Modular (Baixo Acoplamento):** Separação rígida entre um **Core Reutilizável** (`Capturar Áudio → Transcrever → Salvar Áudio & Transcrição`) e **Módulos Plugáveis Independentes** (Resumos/Templates, Conversor MD→PDF/DOCX, Agendador, Calendários, Voice Studio/Voicebox, Ditado Global, MCP e UI).

> [!TIP]
> **Estratégia de Execução:** Este documento consolida a **Fase 1 (Arquitetura Mestre + Contratos do Core)**. Na **Seção 10**, os **6 prompts modulares (RFCs)** e o **Prompt Consolidador Final** já estão calibrados com todas as premissas acima.

---

## 1. Benchmark Profundo dos 5 Projetos Open Source

Uma descoberta crítica desta pesquisa é a **convergência arquitetural do mercado**: dos 5 projetos analisados, **4 utilizam Rust + Tauri v2** (com pontes/sidecars nativos em Swift no macOS quando necessário) e **todos os 5 adotam captura local sem bots**. Além disso, há uma diferença **jurídica/de licença** crucial que precisa ser observada antes de reaproveitar qualquer código.

### 1.1 Matriz Comparativa Consolidada

| Projeto | Stack Principal | Plataformas | Licença | Pontos Fortes Únicos | Limitações / Atenção |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **[Biscotti](https://github.com/scosman/Biscotti)** (`scosman/Biscotti`) | Swift, SwiftUI, CoreAudio, EventKit, WhisperKit, SpeakerKit (Pyannote), `llama.cpp` | macOS (somente Apple Silicon/macOS) | **PolyForm Perimeter 1.0.1** ⚠️ *(Source-available, não OSI)* | Isolamento de IA em processos XPC (libera RAM), memória de *voiceprints* entre reuniões, busca FTS < 1ms, isolamento de eco mic/sistema, vocabulário customizado, servidor MCP | Exclusivo macOS; licença impede uso comercial concorrente direto do código (apenas inspiração *clean-room*) |
| **[Humla](https://github.com/michaelwilhelmsen/humla)** (`michaelwilhelmsen/humla`) | Tauri v2 (Rust) + React/TS/Tiptap + Sidecar Swift (`AVAudioEngine` + `ScreenCaptureKit`) | macOS (foco inicial; base portável) | **MIT** ✅ | Fusão estilo Granola (notas manuais + transcrição), roteamento de STT **por idioma**, diarização offline (FluidAudio/CoreML), chat agêntico com citações, MCP, sync opcional (PocketBase + Caddy + S3/R2 + Litestream) | Sidecar de áudio atual acoplado ao macOS (`ScreenCaptureKit` aciona indicador de tela) |
| **[Voicebox](https://github.com/jamiepine/voicebox)** (`jamiepine/voicebox`) | Tauri v2 (Rust) + React 19/TS + Backend Python FastAPI (PyTorch/MLX/CUDA/ROCm) | macOS, Windows, Linux (+ Docker) | **MIT** ✅ | Clonagem de voz *zero-shot* (~10s), *Voice Design* via prompt textual, multi-engine TTS (Qwen3-TTS, Kokoro, Chatterbox, OmniVoice, TADA), editor timeline multi-track para histórias/audiobooks (M4B/MP3), ditado global por hotkey, API OpenAI-compatível + MCP | Dependência pesada de runtime Python + pesos de vários GB (incompatível com binário único portátil se acoplado diretamente) |
| **[Anarlog](https://github.com/fastrepl/anarlog)** (`fastrepl/anarlog`, ex-Hyprnote/Char) | Tauri v2 + Monorepo Rust (>170 crates) + React/TS (+ experimentos GPUI) | macOS, Linux, Windows | **MIT** (app community) ✅ / Comercial (enterprise) | Arquitetura ultra-desacoplada (`Áudio → Transcrição` independente de `Transcrição → LLM`), Core Audio Taps, Silero ONNX VAD, Apple Speech + `whisper.cpp` (CoreML/Metal/CUDA/DirectML/Vulkan) + Cloud BYOK (Soniox, Deepgram), armazenamento transparente em SQLite + `.md` + áudio local | Complexidade elevada de monorepo se replicado sem critério |
| **[Meetily](https://github.com/Zackriya-Solutions/meetily)** (`Zackriya-Solutions/meetily`) | Tauri (Rust core) + Next.js/React/TS + SQLite | macOS, Windows, Linux | **MIT** (Community) ✅ / Pro comercial | Pipeline de áudio limpo em Rust (`pipeline.rs` com *dual-consumer*: gravador incremental + VAD), suporte nativo a **Whisper** e **NVIDIA Parakeet** local, Ollama + APIs customizadas, foco em compliance (GDPR/HIPAA), modelo de templates + export PDF/DOCX/MD (Pro) | Recursos avançados (templates, exportação rica, auto-detecção) ficam no tier Pro |

> [!WARNING]
> **Alerta de Licenciamento:** `Biscotti` usa **PolyForm Perimeter 1.0.1**, que **não** é open-source OSI e restringe uso competitivo comercial. Trate o Biscotti exclusivamente como referência conceitual (*clean-room design*). Já `Humla`, `Voicebox`, `Anarlog` (app) e `Meetily` (Community) usam **MIT**, permitindo estudo e reaproveitamento arquitetural com atribuição adequada (respeitando licenças individuais dos pesos dos modelos de IA).

---

### 1.2 O Que Extrair de Melhor de Cada Projeto ("DNA do Nosso App")

1. **Do Biscotti (Engenharia de Performance e Inteligência Local):**
   - **Isolamento de Workers de IA:** Nunca carregar modelos pesados de 4–12 GB no mesmo processo da UI. Usar processos *worker* efêmeros (XPC no macOS ou subprocessos gerenciados via IPC/stdin-stdout em Rust) que são encerrados após a transcrição/resumo, devolvendo 100% da RAM ao sistema operacional.
   - **Memória Persistente de Voiceprints:** Salvar embeddings acústicos de palestrantes localmente. Quando "João" fala numa segunda reunião, o sistema reconhece sua voz automaticamente e sugere/aplica o nome usando cruzamento com a lista de convidados do calendário.
   - **Separação Física de Canais (Mic vs. Áudio do Sistema):** Gravar microfone e áudio do sistema em trilhas separadas elimina eco sem destruição de sinal e garante identificação 100% exata entre "Você" e "Participantes Remotos".
   - **Vocabulário Customizado (Glossário):** Dicionário local de siglas, nomes de clientes e termos técnicos injetados como *initial prompt* / *hotwords* nos motores STT.

2. **Do Humla (UX de Produtividade e Roteamento Inteligente):**
   - **Fusão Notas Manuais + Transcrição (Padrão Granola):** Permitir que o usuário digite anotações curtas e livres durante a chamada; ao final, o LLM usa as notas manuais como *âncora de prioridade* e a transcrição como *fonte factual* para gerar o resumo.
   - **Roteamento de STT por Idioma:** Ex.: usar Apple Speech ou Parakeet para Inglês/Português rápido e rotear reuniões multilíngues para Whisper Large V3 Turbo ou Soniox/Deepgram.
   - **Chat Agêntico com Citações Clicáveis:** Perguntar *"o que decidimos sobre o orçamento em outubro?"* e receber respostas com links diretos para o segundo exato do áudio.

3. **Do Anarlog (Arquitetura Limpa e Soberania de Dados):**
   - **Desacoplamento Total das Etapas:** `Captura → VAD → STT → Armazenamento → Pós-processamento LLM → Exportação`. Qualquer etapa pode ser reexecutada depois (ex.: re-transcrever uma gravação antiga com um modelo melhor, ou gerar outro resumo com outro template sem perder o original).
   - **Arquivos Humanos em Disco + SQLite como Índice:** Salvar `.md`, `.txt` e áudio em pastas legíveis (compatível com Obsidian, Git, Syncthing, Finder/Explorer) usando SQLite apenas para índice rápido (`FTS5` + vetores).
   - **Core Audio Process Taps no macOS + VAD Silero ONNX.**

4. **Do Meetily (Pipeline Multiplataforma e Motores Ultrarrápidos):**
   - **Arquitetura *Dual-Consumer* em Rust:** Um fluxo grava o áudio bruto incrementalmente em disco (proteção contra crash/queda de energia — nunca se perde uma reunião!), enquanto um consumidor paralelo passa pelo VAD e alimenta a transcrição em tempo real.
   - **Suporte a NVIDIA Parakeet:** Excelente alternativa ao Whisper para transcrição local com latência dramaticamente menor em CPU/GPU.

5. **Do Voicebox (Estúdio de Voz, Clonagem e Histórias):**
   - **Clonagem Zero-Shot (~10s) e Voice Design por Texto:** Criar perfis de voz a partir de amostras curtas (inclusive recortes autorizados) ou descrições textuais.
   - **Timeline Multi-Track (Histórias / Audiobooks / Briefings):** Montar narrativas multi-voz e exportar como MP3 ou M4B com capítulos — no nosso app, isso permite também transformar atas/resumos em **podcasts executivos narrados**.
   - **Ditado Global por Atalho de Teclado:** Capturar voz em qualquer app do SO, transcrever e colar no cursor (reaproveitando o mesmo motor STT já instalado!).
   - **Servidor MCP Embutido + API Local OpenAI-Compatível:** Permite que agentes externos (Claude Desktop, Cursor, scripts locais) consultem reuniões ou sintetizem voz usando o seu app como hub local.

---

## 2. Decisão de Stack: Rust vs. Go e Arquitetura do Sistema

### 2.1 Comparativo Técnico: Rust (Tauri v2) vs. Go (Wails v2/v3)

| Critério | Rust + Tauri v2 (Recomendado) | Go + Wails v2/v3 | Impacto no Projeto |
| :--- | :--- | :--- | :--- |
| **Áudio em Tempo Real (Callbacks)** | Sem Garbage Collector (GC). Zero pausas *stop-the-world* em callbacks de áudio (`cpal`, `coreaudio-rs`, `wasapi`, `pipewire-rs`). | GC concorrente pode introduzir jitter em callbacks CGo de baixa latência se não houver cuidado extremo. | **Crítico.** Áudio picotado destrói a precisão da transcrição. |
| **Integração com IA Local (C++/Metal/ONNX)** | Bindings diretos de alto desempenho: `whisper-rs`, `ort` (ONNX Runtime), `sherpa-rs`, `llama-cpp-2`, `candle`. Zero overhead de FFI. | Depende de **CGo**, que tem overhead significativo por chamada, dificulta cross-compilation e complica linkagem estática com Metal/CoreML/CUDA. | **Decisivo.** 4 dos 5 projetos de referência escolheram Rust por isso. |
| **Ponte Nativa macOS (Apple Speech, Core Audio Tap, EventKit)** | Integração limpa via `objc2` / `swift-bridge` ou sidecar Swift minimalista com compilação unificada via `build.rs`. | Exige CGo + Objective-C wrappers manuais mais verbosos. | **Muito alto** (prioridade macOS). |
| **Conversão Nativa MD → PDF / DOCX** | **Crate `typst` + `typst-pdf` embutido em Rust puro** (PDF em milissegundos!) + `docx-rs`. Zero dependências externas. | Não possui equivalente nativo com a qualidade tipográfica do Typst; frequentemente força uso de Chromium/wkhtmltopdf ou Pandoc externo. | **Diferencial enorme** para o modo portátil sem instalação. |
| **Tamanho do Binário e Portabilidade** | Binário desktop Tauri v2 típico: **8–20 MB** (usa WebView nativa do SO: WKWebView/WebView2/WebKitGTK). Excelente para rodar sem instalar. | Binário Wails similar (~10–25 MB), porém bibliotecas CGo para ML aumentam complexidade de DLLs/dylibs. | **Empate com vantagem prática para Rust** no bundling ML. |
| **Ecossistema Desktop & Stealth** | Tauri v2 já traz `set_content_protected`, tray icon, hotkeys globais, plugins oficiais e modelo de *capabilities*. | Wails v3 está evoluindo, mas ecossistema de plugins desktop/áudio é menor. | **Vantagem clara para Tauri v2.** |

**Veredito:** **Rust + Tauri v2** (frontend leve em React/TypeScript ou Svelte/TypeScript) é a escolha técnica superior. Reserve **Swift** estritamente para uma biblioteca estática / *helper* enxuto no macOS (`Core Audio Process Tap`, `SpeechAnalyzer`/`SpeechTranscriber` e `EventKit`).

*(Nota sobre UI puramente nativa em Rust como GPUI/Slint/Iced: embora rápidas, têm ecossistema imaturo para editores rich-text como Tiptap e timelines multi-track estilo DAW do Voicebox. Tauri v2 oferece o melhor equilíbrio entre performance nativa em Rust no backend e velocidade de construção de interfaces ricas no frontend.)*

### 2.2 Arquitetura Hexagonal de Baixo Acoplamento: Micro-Core Reutilizável + Módulos Plugáveis

Como o objetivo central é que o **Core (`Captura → Transcrição → Persistência de Áudio e Transcrição`)** seja 100% reutilizável por qualquer outro recurso (Ditado Global, Estúdio de Voz/Voicebox, Resumos, Exportação Agendada, Calendário, CLI ou Agentes MCP), a arquitetura é dividida em **dois anéis estritamente isolados**:

1. **Anel Interno — O CORE (`transcription-core`):**
   - **Zero dependência** de UI, Tauri, LLMs de resumo, Typst/DOCX, calendários ou Voicebox.
   - Compila sozinho como **biblioteca Rust (`lib`)**, **daemon/CLI headless (`bin`)** e **módulo embarcado no Tauri**.
   - Responsabilidades únicas:
     1. Capturar áudio (dual-track mic + sistema ou apenas mic para ditado).
     2. Filtrar fala (Silero VAD) e rotear transcrição (Apple Speech / Whisper / Parakeet / APIs via Router).
     3. Persistir atomicamente áudio + transcrição + metadados na pasta local + índice SQLite.
     4. Emitir **Eventos de Domínio imutáveis** em um **Event Bus** (`SessionStarted`, `AudioChunkCaptured`, `TranscriptSegmentFinalized`, `SessionCompleted { session_id, audio_path, transcript_txt_path, transcript_json_path }`).

2. **Anel Externo — Módulos Consumidores Independentes (Plugins / Crates):**
   - Cada recurso vive em seu próprio crate/módulo, comunicando-se com o Core exclusivamente via **Traits de Porta**, **Event Bus** (Pub/Sub assíncrono via `tokio::broadcast` ou fila persistente SQLite) ou **CLI/IPC local**.
   - Se um módulo falhar ou for desativado (ex.: Voice Studio desligado ou erro na API do Google Calendar), o Core **continua capturando, transcrevendo e salvando sem qualquer impacto**.

```mermaid
flowchart TD
    subgraph CoreRing ["ANEL INTERNO — CORE REUTILIZÁVEL (Zero dep. de UI/LLM/PDF/Calendário)"]
        CA["core-audio (Process Tap / WASAPI / PipeWire + Dual-Track Recorder)"]
        CV["core-vad (Silero ONNX)"]
        CR["core-stt + core-router (Apple Speech / Whisper / Parakeet / APIs + Failover)"]
        CD["core-diarization (Canal Físico + Voiceprints)"]
        CS["core-storage (Pastas Locais Áudio+TXT+JSON + SQLite FTS5)"]
        EB["core-bus (Event Bus Pub/Sub + Comandos + CLI/IPC Local)"]
        
        CA --> CS
        CA --> CV --> CR --> CS
        CA --> CD --> CS
        CS --> EB
    end

    subgraph Modules ["ANEL EXTERNO — MÓDULOS DESACOPLADOS (Consomem o Core)"]
        M1["mod-summarizer (LLM Router + MiniJinja Templates + Notas Manuais)"]
        M2["mod-converter (AST -> Typst PDF / docx-rs / HTML / SRT)"]
        M3["mod-scheduler (Cron + Catch-up + Exportação Áudio/TXT/PDF)"]
        M4["mod-calendar (EventKit / Google / Outlook / iCloud / .ics)"]
        M5["mod-voice-studio (TTS ONNX + Sidecar Voicebox: Clonagem/Histórias)"]
        M6["mod-dictation (Ditado Global Hotkey -> Reusa core-audio + core-stt)"]
        M7["mod-mcp (MCP Server + API Local OpenAI-Compatible)"]
        UI["app-ui (Tauri v2 Stealth Shell: Menu Bar, HUD, Editor, Timeline)"]
    end

    EB <--> M1
    EB <--> M2
    EB <--> M3
    M4 -- "Metadados & Auto-Start/Stop" --> EB
    EB <--> M5
    M6 -- "Reuso direto de Captura+STT" --> CA
    EB <--> M7
    EB <--> UI
```

**Reuso Concreto do Core pelos Demais Módulos:**
- **`mod-dictation` (Ditado Global):** Chama diretamente `core-audio (mic-only)` + `core-stt` em modo efêmero (sem gravar reunião), colando o texto na janela ativa.
- **`mod-voice-studio` (Clonagem de Voz):** Reutiliza `core-stt` para auto-transcrever a amostra de 10s necessária na clonagem *zero-shot* e consome `summary.md` para gerar briefings/podcasts narrados.
- **`mod-scheduler` (Agendador de Exportação):** Consome apenas `core-storage` (áudio + `transcript.txt`) e dispara `mod-converter` se o job pedir PDF/DOCX — funciona até em modo CLI headless via `LaunchAgent` sem abrir a interface gráfica!
- **`mod-summarizer` e `mod-converter`:** Escutam o evento `SessionCompleted` do `core-bus`, geram `summary.md` via template e convertem automaticamente para `.pdf`/`.docx` em background.

---

## 3. Captura de Áudio Invisível (Zero-Bot) e Modo Stealth em Reuniões

O requisito *"não pode ficar visível para que as pessoas vejam nas reuniões"* envolve **duas camadas técnicas independentes** que precisam ser resolvidas juntas.

### 3.1 Camada 1: Invisibilidade na Reunião (Zero-Bot & Captura OS-Level)

Nenhum bot entra no Zoom, Google Meet, Microsoft Teams, Discord, Slack Huddle ou FaceTime. A captura ocorre no barramento de áudio do sistema operacional:

- **macOS (Prioridade #1 — macOS 14.2+):**
  - **Use `AudioHardwareCreateProcessTap` (`CATapDescription`) em vez de `ScreenCaptureKit`!**
  - **Por que isso é crucial:**
    1. `ScreenCaptureKit` exige criar um stream de vídeo *dummy* (2×2 px) mesmo só querendo áudio, **força obrigatoriamente a pílula roxa/azul de "Gravação de Tela" na barra de menu** (que não pode ser removida por API) e pede permissão intrusiva de *Gravação de Tela*.
    2. `AudioHardwareCreateProcessTap` atua no nível HAL do Core Audio, solicita apenas a permissão restrita de **System Audio Recording** (`NSAudioCaptureUsageDescription`), captura inclusive chamadas Continuity/daemons sem janela (`callservicesd`, `avconferenced`) e permite filtrar processos específicos ou capturar saída global excluindo o próprio app.
  - **Gotcha de Engenharia:** Se a permissão TCC de áudio do sistema for negada ou invalidada por mudança de assinatura, o tap pode **não lançar erro e simplesmente entregar zeros (silêncio)**. Implemente um *detector de silêncio absoluto* nos primeiros 2 segundos de captura para alertar o usuário sobre permissão TCC!
  - **Microfone + Sistema em Canais Separados:** Captura do microfone via `AVAudioEngine` (com *Voice Processing* opcional) ou `cpal` em canal L, e Process Tap no canal R. Elimina eco acústico e simplifica diarização.

- **Windows (Windows 10/11):**
  - **WASAPI Loopback (`AUDCLNT_STREAMFLAGS_LOOPBACK`):** Captura áudio de saída do dispositivo padrão sem precisar instalar drivers virtuais (como VB-Cable) — **fundamental para o requisito Non-Admin!**
  - **Application Loopback API (Windows 10 Build 20348+ / Windows 11):** Permite capturar áudio de um PID específico (`ActivateAudioInterfaceAsync` com `AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS`), evitando gravar notificações do Spotify/YouTube durante a reunião.

- **Linux:**
  - **PipeWire (`pipewire-rs`):** Padrão moderno (Ubuntu 22.10+, Fedora, Arch). Permite criar nós virtuais de captura por aplicativo/stream em espaço de usuário sem root.
  - **Fallback PulseAudio (`libpulse-binding`):** Captura via fonte `.monitor` do sink padrão.

### 3.2 Camada 2: Invisibilidade Visual durante Compartilhamento de Tela

Se o usuário compartilhar a tela na reunião, a janela do app não deve aparecer para os demais participantes:

| Sistema Operacional | Mecanismo Técnico | Eficácia Real & Armadilhas |
| :--- | :--- | :--- |
| **Windows** | Tauri v2 `appWindow.setContentProtected(true)` → Win32 `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` | **Alta (~100%).** A janela fica totalmente invisível em compartilhamentos do Zoom, Teams, Meet, Discord e capturas de tela (requer DWM ativo, padrão no Win 10/11). |
| **macOS** | Tauri v2 `setContentProtected(true)` → `NSWindow.sharingType = .none` + **`LSUIElement` / `ActivationPolicy::Accessory`** | **⚠️ Alerta Crítico macOS 15+ (Sequoia) e macOS 26 (Tahoe):** O `ScreenCaptureKit` da Apple captura composições de framebuffer que **ignoram `NSWindow.sharingType = .none` em compartilhamento de tela inteira**! |
| **Linux** | Depende do compositor Wayland (extensões de privacidade) ou X11 | **Limitada.** X11 não suporta exclusão confiável por janela. |

**Estratégia "Stealth Máximo em Camadas" (Dock + Compartilhamento de Tela no macOS e Windows):**
1. **Invisível no Dock e no `Cmd+Tab` (macOS):**
   - Definir `<key>LSUIElement</key><true/>` no `Info.plist` **e** chamar `app.set_activation_policy(tauri::ActivationPolicy::Accessory)` no startup do Tauri v2.
   - Resultado: zero ícone no Dock, zero entrada no `Cmd+Tab`, zero entrada na lista de "Compartilhar Janela" do Zoom/Teams/Meet quando oculto!
2. **Janela `NSPanel` Não-Ativável + `sharingType = .none` (macOS) e `WDA_EXCLUDEFROMCAPTURE` (Windows):**
   - Habilitar `appWindow.setContentProtected(true)` (com `"core:window:allow-set-content-protected"` nas *capabilities* do Tauri v2).
   - No macOS, configurar a janela auxiliar como `NSPanel` com `collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .stationary]` e `sharingType = .none`. No Windows, `WDA_EXCLUDEFROMCAPTURE` garante ocultação efetiva (~100%) em Zoom/Teams/Meet/Discord/OBS.
3. **Proteção Definitiva contra o Vazamento do `ScreenCaptureKit` no macOS 15+/26:**
   - Como a Apple trata `NSWindow.sharingType = .none` como constante legada e o `ScreenCaptureKit` (usado por Zoom/Teams/Chrome modernos) pode capturar o framebuffer composto em compartilhamento de **Tela Inteira**:
     - **Modo Operação 100% Headless (Padrão durante reuniões):** A gravação roda completamente sem janela aberta (apenas o ícone super discreto — ou até mesmo ocultável — na Menu Bar + controle por atalhos globais como `Cmd+Shift+R` gravar/parar, `Cmd+Shift+M` marcar timestamp).
     - **Panic Hide & Auto-Hide Automático:** Atalho instantâneo (`Cmd+Shift+H`) para ocultar todas as janelas imediatamente + watcher opcional que detecta janelas/indicadores de compartilhamento ativo e recolhe automaticamente o HUD sem interromper a gravação.
     - **Ícone Camaleão na Menu Bar:** Opção para ocultar até o indicador visual de "gravando" (ponto vermelho) ou usar ícone neutro monocromático na Menu Bar durante chamadas.

> [!NOTE]
> **Compliance e Ética:** Como o app grava localmente sem avisar participantes via bot, adicione uma configuração opcional de *lembrete de consentimento* para o próprio usuário (LGPD/GDPR/políticas corporativas), mantendo 100% do controle nas mãos dele.

---

## 4. Pipeline Híbrido de Transcrição (Apple Speech + Open Source + APIs) e Model Router com Failover

### 4.1 Motores de Transcrição (STT) Suportados

1. **Apple Speech Nativo (macOS — Prioridade #1):**
   - **macOS 26 (Tahoe) ou superior — `SpeechAnalyzer` + `SpeechTranscriber`:** Framework moderno introduzido pela Apple para substituir o legado `SFSpeechRecognizer`. Projetado para áudio de longa duração (reuniões inteiras), 100% on-device no Apple Silicon, **>2× mais rápido que Whisper Large V3 Turbo** em benchmarks reais, com modelos baixados e gerenciados pelo próprio macOS (**0 MB adicionados ao nosso binário portátil!**). Entrega resultados parciais (voláteis) e finais com timestamps de palavra via `AsyncSequence`.
   - **macOS 14–15 (Fallback) — `SFSpeechRecognizer`:** Com `requiresOnDeviceRecognition = true` e chunking automático a cada ~45–50 segundos (contornando o limite histórico de ~1 minuto por tarefa).
   - **Limitação a gerenciar:** Cobertura de idiomas do `SpeechTranscriber` ainda é menor que a do Whisper — o **Router** resolve isso automaticamente checando `SpeechTranscriber.supportedLocales` antes de rotear!

2. **Modelos Open Source Locais (Multiplataforma):**
   - **Whisper (`whisper-rs` / `whisper.cpp`):** Modelos `small`, `medium`, `large-v3-turbo` (quantização Q5_K/Q8_0). Aceleração via **CoreML/Metal** (macOS), **CUDA/Vulkan/DirectML** (Windows/Linux). Excelente suporte a Português (PT-BR) e reuniões bilíngues.
   - **NVIDIA Parakeet TDT v2/v3 (`sherpa-rs` / `ort` ONNX Runtime):** Ultrarrápido em CPU/GPU, ideal para transcrição live de baixíssima latência (inglês e idiomas europeus suportados pela família v3).
   - **Silero VAD (ONNX):** Obrigatório antes de qualquer STT para descartar silêncio, impedir alucinações clássicas do Whisper (*"Obrigado por assistir..."*) e reduzir custos de API em 30–60%.

3. **Provedores de STT via API (BYOK — Bring Your Own Key):**
   - **Deepgram Nova-2/Nova-3** (streaming WebSocket + diarização excelente)
   - **Soniox** (excelente troca de idioma *code-switching* na mesma frase)
   - **Groq Whisper API** (custo baixíssimo e velocidade extrema para lotes)
   - **OpenAI (`gpt-4o-transcribe` / `whisper-1`)**, **AssemblyAI**, **ElevenLabs Scribe**, **Google Gemini Audio** (capaz de transcrever + diarizar + entender contexto técnico com prompt).

### 4.2 Arquitetura do Model Router com Failover Automático (STT e LLM)

O mesmo padrão arquitetural de **Router Resiliente** deve governar tanto **STT** quanto **LLMs de Resumo/Chat**:

```mermaid
flowchart LR
    In["Áudio Chunk / Transcript"] --> Policy["Policy Engine (Modo Privacidade, Idioma, Latência, Custo)"]
    Policy --> Chain["Cadeia Ordenada de Provedores (Ex: P1 -> P2 -> P3)"]
    
    subgraph CB ["Circuit Breaker & Execution Engine (Rust)"]
        P1["Primário (ex: Deepgram / OpenAI)"]
        Check{"Erro / Timeout / 429 / 5xx?"}
        P2["Fallback 1 (ex: Groq / Anthropic)"]
        P3["Fallback Local Garantido (Apple Speech / Whisper / Ollama)"]
    end
    
    Chain --> P1 --> Check
    Check -- "Sucesso (200)" --> Out["Saída Padronizada + Telemetria"]
    Check -- "Falha Transitória (Retry c/ Backoff + Jitter)" --> P1
    Check -- "Falha Persistente / 401 / 402 / 429 / Timeout (Abre Circuito)" --> P2
    P2 -- "Falhou" --> P3 --> Out
```

**Regras de Engenharia do Router:**
- **Regra de Ouro Anti-Perda:** O áudio bruto já está persistido em disco *antes* de entrar no Router. Mesmo se todos os provedores falharem ou faltar bateria/internet, a fila de jobs em SQLite marca o segmento como `pending_transcription` e reprocessa automaticamente quando a rede ou o motor local estiver disponível.
- **Classificação Precisa de Erros:**
  - *Disparam Failover Imediato:* `401/403` (chave inválida/expirada), `402` (sem crédito), `429` (rate limit excedido), `500/502/503/504` (instabilidade do provedor), `Timeout` / `DNS/TLS error` (offline).
  - *NÃO disparam Failover cego:* `400 Bad Request` por payload malformado (corrigir/normalizar antes ou logar erro estruturado).
- **Circuit Breaker por Provedor:** Após $N$ falhas consecutivas (ex.: 3 falhas em 60s), o provedor entra em estado `OPEN` por um período de *cooldown* (ex.: 120s), evitando somar latência de timeout a cada chunk de áudio. Após o cooldown, entra em `HALF-OPEN` para testar 1 requisição.
- **Perfis de Roteamento Configuráveis:**
  - *Perfil "Privacidade Absoluta (Air-Gapped)":* Nunca chama APIs externas (`Apple Speech → Whisper Local → Parakeet`; `llama.cpp/Ollama`).
  - *Perfil "Máxima Qualidade com Rede de Segurança":* `Soniox/Deepgram → Groq Whisper → Apple Speech/Whisper Local`; `Claude/Gemini/GPT → OpenRouter → Local LLM`.
  - *Perfil "Por Idioma" (inspirado no Humla):* `pt-BR → Deepgram/Whisper Large V3 Turbo`; `en-US → Apple SpeechAnalyzer / Parakeet`.

---

## 5. Integração dos Recursos do Voicebox (Clonagem, Histórias e Vozes Sintéticas)

Integrar o **Voicebox** diretamente no binário principal causaria um problema sério: enquanto um app Rust/Tauri pesa ~15–25 MB, o backend do Voicebox usa Python + PyTorch/MLX + pesos de vários gigabytes. A solução elegante é uma **Arquitetura de Voz em 3 Níveis (Modular & Sob Demanda)**:

### 5.1 Os 3 Níveis do Subsistema de Síntese e Clonagem

1. **Nível 1 — Motor TTS Ultraleve Embutido (Zero Python, Pure Rust + ONNX):**
   - Usa **`kokoro-onnx`** ou **`sherpa-onnx`** diretamente via crate `ort` no Rust.
   - Pesos compactos (~80–300 MB baixados na primeira vez para a pasta de modelos).
   - **Caso de uso:** Ler em voz alta resumos de reuniões, notificações ou gerar áudio-briefings rápidos instantaneamente, funcionando perfeitamente no **modo portátil sem instalar nada**.

2. **Nível 2 — Sidecar Local "Voice Studio" Sob Demanda (Arquitetura Voicebox):**
   - Ativado opcionalmente pelo usuário em *Configurações → Voice Studio → Baixar Runtime*.
   - Baixa um runtime Python completamente isolado em espaço de usuário (empacotado via `uv` standalone ou ambiente portátil em `./runtimes/voice-studio/`, **sem precisar de admin ou Python pré-instalado**).
   - Executa o servidor FastAPI local (`127.0.0.1:<porta-dinâmica>`) acelerado por **MLX** (Apple Silicon), **CUDA** (NVIDIA) ou **ROCm/CPU**, expondo a mesma interface OpenAI-compatível + endpoints estendidos do Voicebox:
     - `POST /v1/audio/speech` (síntese compatível com OpenAI)
     - `POST /profiles/clone` (clonagem *zero-shot* com clipe de ~10s + auto-transcrição via Whisper local)
     - `POST /profiles/design` (*Voice Design* por texto via **Qwen3-TTS / Qwen VoiceDesign / OmniVoice**)
     - Motores alternáveis: **Qwen3-TTS**, **Kokoro**, **Chatterbox**, **OmniVoice** (23 idiomas), **HumeAI TADA** (expressividade paralinguística).
   - **Gestão de Memória (lição do Biscotti):** O sidecar só sobe quando o usuário abre a aba *Voice Studio* ou dispara uma renderização, e pode ser encerrado automaticamente após $X$ minutos ocioso para liberar VRAM/RAM.

3. **Nível 3 — Bridge Externo / APIs Cloud (via Router):**
   - Permite apontar para uma instância **Voicebox** rodando em outra máquina na rede local (ex.: servidor com GPU/Mac Studio) ou APIs cloud (ElevenLabs, OpenAI TTS, Google Gemini TTS, Cartesia) com fallback automático para o Nível 1/2.

### 5.2 Sinergias Exclusivas (Transcrição + Voice Studio)

- **Editor Timeline Multi-Track ("Estúdio de Histórias & Briefings"):** Interface DAW simplificada no frontend React (ondas de áudio, múltiplas faixas de narradores, pausas, trilha de fundo) com mixagem final em Rust (`symphonia` / `rubato` / `ffmpeg` sidecar opcional) exportando **MP3** ou **M4B com capítulos**.
- **"Meeting-to-Podcast" (Briefing Executivo em Áudio):** Um botão pega o resumo Markdown da reunião (ou o consolidado semanal das reuniões), usa o LLM para transformar em um diálogo de 2 apresentadores (ou narração solo) e renderiza automaticamente com as vozes sintéticas ou clonadas do usuário!
- **Criação de Histórias / Roteiros:** Importar roteiro em Markdown (`**Narrador:** ...`, `**Personagem A:** ...`), mapear cada personagem para um perfil de voz clonado ou desenhado por texto, gerar os clipes em lote e montar a timeline automaticamente.

---

## 6. Armazenamento Local Transparente, Templates, Conversor Universal e Agendamento

### 6.1 Estrutura de Pastas Local (Simples, Portátil e Auditável)

Ao contrário de apps que escondem tudo em bancos proprietários, o armazenamento segue o princípio **Filesystem-First + SQLite Index**:

```text
<WorkspaceDir>/                       # Ex: ~/Meetings/ ou ./data/ (modo portátil)
├── _system/
│   ├── index.sqlite                  # Metadados, FTS5, embeddings, fila de jobs, schedules
│   ├── voiceprints/                  # Embeddings de palestrantes & perfis de voz
│   ├── templates/                    # Templates .md / .typ (Typst) / .docx-style editáveis
│   └── models/                       # Pesos baixados (Whisper, Parakeet, Silero, Kokoro)
├── recordings/
│   └── 2026/
│       └── 12/
│           └── 2026-12-03_14-00_revisao-arquitetura/
│               ├── metadata.json     # Título, participantes, calendário, tags, hashes
│               ├── audio.opus        # Áudio compactado (ou .wav/.flac lossless opcional)
│               ├── transcript.txt    # Transcrição limpa pronta para exportação
│               ├── transcript.json   # Palavras, timestamps, speaker_id, confiança
│               ├── notes.md          # Anotações manuais feitas durante a reunião
│               ├── summary.md        # Resumo gerado via template
│               └── exports/
│                   ├── resumo_executivo.pdf
│                   └── resumo_executivo.docx
└── stories/                          # Projetos do Estúdio de Voz / Histórias
    └── 2026-12-03_briefing-semanal/
        ├── project.json
        ├── clips/
        └── output.m4b
```

**Vantagens diretas:** O usuário pode abrir qualquer pasta no Finder/Explorer, apontar o Obsidian para `recordings/`, fazer backup via rsync/Time Machine ou alimentar facilmente qualquer rotina agendada.

### 6.2 Sistema de Templates de Resumo (Markdown + PDF)

- **Motor de Templates em Rust:** **`minijinja`** (sintaxe Jinja2 familiar, ultrarrápido, zero dependências).
- Cada template consiste em um arquivo YAML/Markdown contendo:
  1. `system_prompt` e `user_prompt` (instruções ao LLM: seções obrigatórias, tom, idioma, regras de extração de *Action Items*).
  2. `markdown_layout` (estrutura final com variáveis como `{{ meeting.title }}`, `{{ meeting.date }}`, `{{ attendees }}`, `{{ summary.decisions }}`, `{{ action_items }}`).
  3. `pdf_theme` (referência a um tema Typst: *Executivo Clean*, *Ata Formal*, *Técnico/ADR*, *Minimalista*).
- **Templates Prontos de Fábrica:** Ata Executiva, 1:1 (One-on-One), Daily/Standup, Discovery Técnico, Entrevista de Candidato, Reunião Comercial (BANT/MEDDIC), Aula/Palestra.

### 6.3 Conversor Universal Embutido (Markdown → PDF, DOCX e Outros)

Para manter o app **rápido, portátil e sem exigir Pandoc, LaTeX ou LibreOffice instalados**, utilize uma arquitetura **AST-First em Rust Puro**:

```mermaid
flowchart LR
    MD["Markdown (.md + Frontmatter YAML)"] --> Parser["Parser GFM (comrak / pulldown-cmark)"]
    Parser --> AST["IR / Document AST Unificado"]
    AST --> Typst["Backend PDF: typst + typst-pdf (Pure Rust, <100ms, Templates Profissionais)"]
    AST --> Docx["Backend DOCX: docx-rs (Pure Rust: Headings, Tabelas, Listas, Estilos)"]
    AST --> HTML["Backend HTML: Self-contained CSS + Print Styles"]
    AST --> Plain["Backend TXT / SRT / VTT / JSON"]
    AST -. "Opcional (se usuário apontar binário externo)" .-> Pandoc["Adapter Pandoc (EPUB, ODT, RTF, LaTeX)"]
```

- **Por que Typst embutido (`typst` + `typst-pdf`) é um divisor de águas?**
  - Compila diretamente em memória dentro do processo Rust (sem abrir navegador headless como Puppeteer/Chromium, que adicionaria ~300 MB e lentidão!).
  - Suporte nativo a cabeçalhos/rodapés com paginação (`Página 1 de 4`), tabelas multi-página, callouts coloridos, tipografia de altíssima qualidade, fontes embarcadas (Inter/Roboto/JetBrains Mono) e renderização em **~20–80 ms**.
- **Conversor Independente na UI ("Conversor de Documentos"):** Expor o mesmo motor em uma aba/ferramenta dedicada onde o usuário arrasta qualquer `.md` (mesmo fora das reuniões) e converte em lote para **PDF, DOCX, HTML ou TXT** escolhendo o template visual.

### 6.4 Motor de Agendamento de Exportações (Audio + `.txt` + Resumos)

O agendador precisa funcionar tanto com o app aberto quanto se recuperando caso o computador estivesse suspenso no horário agendado:

- **Engine Interna (Rust + Tokio + SQLite):**
  - Agendamento via cron padrão (`0 18 * * 1-5`, "todo dia às 18h", "toda sexta", ou gatilho *pós-reunião + 5 min*).
  - **Tabela `export_jobs` e `export_runs` no SQLite:** Registra `last_run_at`, `next_run_at`, checksum dos arquivos já exportados (para exportação incremental sem duplicar) e **política de *catch-up*** (se o Mac estava dormindo às 18h, executa automaticamente assim que acordar).
- **Persistência em Background sem Admin (Opcional via UI):**
  - **macOS:** Gera um `LaunchAgent` em `~/Library/LaunchAgents/com.meuapp.exporter.plist` (nível de usuário, **zero sudo**!) que invoca `meuapp --run-scheduled-exports` em modo CLI headless.
  - **Windows:** Registra tarefa no Agendador de Tarefas em escopo de usuário atual (`schtasks /Create` sem `/RL HIGHEST`).
  - **Linux:** Cria timer em `~/.config/systemd/user/meuapp-export.timer`.
- **O que cada Regra de Agendamento permite configurar:**
  - **Escopo/Filtro:** Todas as reuniões novas, ou filtro por calendário/tag/palavra-chave.
  - **Artefatos:** Áudio (`.opus` / `.mp3` / `.wav`), Transcrição (`.txt` com ou sem timestamps/speakers), Resumo (`.md`, `.pdf`, `.docx`), ou pacote consolidado `.zip`.
  - **Padrão de Nomenclatura:** Ex.: `{YYYY}-{MM}-{DD}_{slug}_{tipo}.{ext}`.
  - **Destinos:** Pasta local/externa (ex.: pasta sincronizada do Google Drive/iCloud/OneDrive/Dropbox/NAS), **S3 / Cloudflare R2**, **SFTP**, **WebDAV**, ou **Webhook HTTP** (ex.: enviar para n8n/Notion/Obsidian Sync).

---

## 7. Integração com Calendários (Google, Outlook, iCloud e iCal)

### 7.1 Estratégia Unificada (`CalendarProvider` Trait)

| Provedor | Método Técnico Recomendado | Autenticação / Requisitos | Notas Importantes |
| :--- | :--- | :--- | :--- |
| **macOS Nativo (EventKit)** | Bridge Swift `EKEventStore` | Permissão nativa TCC (`NSCalendarsFullAccessUsageDescription`) | **Atalho de Ouro no macOS:** Lê automaticamente **iCloud, Google, Outlook e assinaturas iCal** que já estejam sincronizados no app Calendário do macOS, sem precisar configurar OAuth individual! |
| **Google Calendar** | Google Calendar API v3 (REST + `syncToken` incremental) | OAuth 2.0 **PKCE** com callback local (`http://127.0.0.1:<porta>`) | Multiplataforma (macOS/Win/Linux). Tokens guardados no Keychain (macOS), Credential Manager (Win) ou Secret Service (Linux) via crate `keyring`. |
| **Microsoft Outlook / 365** | Microsoft Graph API (`/me/calendarView` + Delta Query) | OAuth 2.0 **PKCE** (Microsoft Identity Platform) | Suporta contas pessoais (`outlook.com`) e corporativas Microsoft 365 (observando políticas de consentimento do tenant corporativo). |
| **iCloud Calendar (Win/Linux ou Direto)** | **CalDAV** (`https://caldav.icloud.com`) via `reqwest` + XML/WebDAV | Apple ID + **App-Specific Password** (armazenada no cofre do SO) | Única forma estável fora do macOS EventKit. |
| **iCal (`.ics` / `webcal://`)** | HTTP GET periódico (com `ETag` / `If-Modified-Since`) ou monitoramento de arquivo local `.ics` | Sem auth (URL secreta) ou Basic Auth opcional | Parser Rust (`icalendar` / `ical` + `rrule` para expansão de recorrências!). Cobre praticamente qualquer calendário corporativo bloqueado para OAuth. |

### 7.2 Como o Calendário Potencializa o App
1. **Pré-preenchimento Automático:** Título da reunião, horário, descrição/pauta e lista de participantes são anexados ao `metadata.json`.
2. **Boost de Precisão na Transcrição e Diarização:** Os nomes dos participantes do convite são injetados no vocabulário do STT e no prompt do LLM para grafar corretamente nomes próprios e atribuir quem disse o quê.
3. **Detecção de Reunião e Gatilho Inteligente:** Alerta discreto (ou auto-gravação configurável) quando chega a hora de um evento com link Meet/Zoom/Teams + áudio do sistema ativo, e parada automática quando o áudio da chamada silencia por $N$ minutos.

---

## 8. Instalação Local com Admin (Máquinas Próprias), TCC Permanente e Modo Portátil Opcional

Como o aplicativo será usado **exclusivamente nas suas próprias máquinas** e pode utilizar privilégios de administrador na instalação/configuração inicial, podemos eliminar **todas** as dores de cabeça clássicas de permissões do macOS sem pagar por uma conta Apple Developer, mantendo ainda a flexibilidade de execução portátil quando desejar.

### 8.1 Segredo de Ouro no macOS: Certificado Local Self-Signed para TCC Permanente (Custo \$0)

- **O Problema do Ad-Hoc Signing (`--sign -`):** Cada vez que você recompila o app localmente, a assinatura ad-hoc muda o hash do binário. O macOS vincula permissões **TCC** (Microfone, Core Audio Process Tap, EventKit, Accessibility para atalhos globais) ao *Designated Requirement* da assinatura — logo, toda recompilação faz o macOS resetar silenciosamente as permissões!
- **A Solução Definitiva (com Admin na sua máquina):**
  1. Criar **uma única vez** um certificado raiz *Self-Signed* de **Code Signing** (validade de 10 anos via `openssl` ou Keychain Access), importá-lo no Keychain e marcá-lo como **Always Trust** para *Code Signing*.
  2. Configurar no `tauri.conf.json` (`"signingIdentity": "MeuApp Local Dev"`) ou script de build (`codesign --force --deep --options runtime --sign "MeuApp Local Dev" MeuApp.app`).
  3. Instalar em `/Applications/MeuApp.app` via script de setup (que também remove qualquer `com.apple.quarantine` e instala o `LaunchAgent` de agendamentos).
  - **Resultado:** Você pode recompilar e atualizar o app 100 vezes sem **nunca** perder as permissões de Microfone, Áudio do Sistema, Calendário ou Atalhos Globais!

### 8.2 Modo Instalado (Padrão) + Modo Portátil Automático (Zero-Install)

Na inicialização do Core Rust, a resolução de diretórios segue prioridade determinística:
1. Variável de ambiente `KAGE_KOE_DATA_DIR` (se definida e não-vazia; nome canônico fixado na RFC 07 §1.2.3, substituindo o antigo `APP_DATA_DIR`).
2. Arquivo marcador `portable.mode` (ou pasta `./data/` gravável) ao lado do executável → **Modo 100% Portátil** (útil para testar builds ou levar em SSD externo entre suas máquinas sem instalar).
3. Padrão instalado → diretórios nativos estáveis (`~/Library/Application Support/<app>` no macOS, `%LOCALAPPDATA%\<app>` no Windows, `~/.local/share/<app>` no Linux), com a pasta de gravações/transcrições apontando para um caminho simples escolhido por você (ex.: `~/Meetings/`).

### 8.3 Empacotamento por Sistema Operacional

- **macOS (Prioridade #1):** `/Applications/MeuApp.app` assinado com seu certificado local persistente + script de setup idempotente (`scripts/install-macos.sh`) + `Info.plist` completo (`LSUIElement=true`, `NSAudioCaptureUsageDescription`, `NSMicrophoneUsageDescription`, `NSCalendarsFullAccessUsageDescription`, `NSSpeechRecognitionUsageDescription`).
- **Windows:** Instalador NSIS (admin ou user-space) **ou** `.zip` portátil executável direto; registro opcional de tarefa agendada no Task Scheduler.
- **Linux:** `AppImage` (execução direta sem instalação) ou pacote `.deb`/tarball + `systemd --user` timer.

---

## 9. Roadmap Sugerido (Do MVP ao Ecossistema Completo)

| Fase | Foco Principal | Entregáveis-Chave |
| :--- | :--- | :--- |
| **Fase 1 (MVP macOS)** | Captura Stealth + Transcrição + Storage Local | Tauri v2 + Rust workspace; Core Audio Process Tap + Mic dual-track; Silero VAD; Apple Speech (`SpeechAnalyzer`/`SFSpeechRecognizer`) + Whisper local; pastas locais `.opus`/`.txt`/`.md` + SQLite FTS5; modo portátil + menu bar stealth. |
| **Fase 2 (Inteligência & Export)** | Router, Resumos, Conversor e Agendamento | Model Router (STT + LLM) com Circuit Breaker e failover; fusão notas manuais + transcrição; templates `minijinja`; conversor nativo **MD → PDF (Typst) / DOCX (`docx-rs`)**; agendador de exportação com *catch-up*. |
| **Fase 3 (Calendários & Multiplataforma)** | Windows/Linux + Calendários + Diarização | WASAPI Loopback (Win) + PipeWire (Linux); `WDA_EXCLUDEFROMCAPTURE`; EventKit + Google/Outlook OAuth PKCE + iCloud CalDAV + `.ics`; diarização offline + memória de voiceprints; NVIDIA Parakeet. |
| **Fase 4 (Voice Studio & Agentes)** | Voicebox + Ditado Global + MCP | TTS embarcado (`kokoro-onnx`); sidecar sob demanda estilo Voicebox (clonagem 10s, Voice Design, Qwen3-TTS/Chatterbox); editor timeline multi-track de Histórias/Briefings (MP3/M4B); ditado global por hotkey; servidor MCP + API local OpenAI-compatível. |

---

## 10. Resposta à Sua Pergunta: Qual é a Melhor Estratégia? + Prompts Modulares Prontos

### Por que o Modelo Híbrido (Relatório Mestre + 6 Prompts Isolados + Consolidador) é a Melhor Opção?

1. **Se você fizer apenas 1 prompt gigante para tudo:** O nível de detalhe de código, schemas SQL, APIs de SO e tratamento de erros fica raso em alguns módulos por competição de contexto.
2. **Se você fizer apenas prompts isolados desde o início (sem um Relatório Mestre):** Cada resposta pode tomar decisões incompatíveis entre si (ex.: um módulo assumir Go, outro assumir Python monolítico, outro assumir Pandoc instalado).
3. **Com o Modelo Híbrido (o que estamos fazendo agora):** Este relatório já fixou os **contratos globais** (Rust + Tauri v2, Swift bridge no macOS, Storage Filesystem-First + SQLite, Sidecar sob demanda para Voice Studio, Modo Portátil Non-Admin). Agora você pode executar cada um dos **6 prompts abaixo em conversas isoladas** para gerar **RFCs densas prontas para implementação** e, ao final, rodar o **Prompt 7 (Consolidador Final)** colando os 6 relatórios!

---

### Prompt 1 — Módulo do Core: Captura de Áudio Multiplataforma, Stealth Máximo (Dock + Tela) e Permissões

```text
Você é um Arquiteto de Sistemas especialista em Rust, macOS Core Audio/AppKit, Windows WASAPI/Win32 e Linux PipeWire.
Contexto arquitetural fixado:
- Aplicativo pessoal multiplataforma (prioridade macOS) em Rust + Tauri v2, local-first, zero-bot.
- Instalação com admin permitida nas máquinas próprias (com certificado self-signed local no Keychain do macOS para TCC permanente) + modo portátil opcional.
- Arquitetura estritamente modular com baixo acoplamento: `core-audio` e `core-bus` pertencem ao Core Reutilizável (zero dependência de UI, LLM, PDF ou Calendário) para serem reutilizados por Reuniões, Ditado Global e Voice Studio.

Crie uma Especificação Técnica (RFC) ultra-densa para `core-audio` e `app-stealth` cobrindo:
1. Captura dual-track (microfone + áudio do sistema) no macOS 14.2+ usando `AudioHardwareCreateProcessTap` (`CATapDescription`) via ponte Swift/C-ABI para Rust, comparando edge cases vs `ScreenCaptureKit` e incluindo detecção automática de silêncio por bloqueio TCC.
2. Captura equivalente no Windows (WASAPI Loopback + Application Loopback por PID) e no Linux (PipeWire nativo com fallback PulseAudio).
3. Pipeline assíncrono em Rust (dual-consumer: gravação contínua em disco com resiliência a crash em Opus/WAV + resampling 16kHz mono + Silero ONNX VAD) desacoplado via traits e Event Bus (`tokio::broadcast` / canais tipados) para permitir reuso em modo "Reunião (Dual-Track)" ou "Ditado (Mic-Only)".
4. Stealth Máximo no Dock e em Compartilhamento de Tela:
   - macOS: `LSUIElement=true`, `ActivationPolicy::Accessory`, `NSPanel` não-ativável (`ignoresCycle`, `canJoinAllSpaces`, `fullScreenAuxiliary`), `setContentProtected(true)` (`NSWindow.sharingType = .none`) + camada de proteção contra vazamento do `ScreenCaptureKit` no macOS 15+/26 (operação 100% headless via atalhos globais, Panic Hide instantâneo, auto-hide ao detectar compartilhamento de tela e ícone camaleão/ocultável na Menu Bar).
   - Windows: `WDA_EXCLUDEFROMCAPTURE` + ocultação da barra de tarefas/Alt+Tab.
   - Linux: melhores práticas em Wayland/X11.
5. Defina traits Rust concretas, contratos do Event Bus, estruturas lock-free de áudio, crates recomendadas, `Info.plist`/entitlements completos e checklist de testes.
```

---

### Prompt 2 — Módulo do Core: Transcrição Híbrida (Apple Speech + Open Source + APIs), Diarização e Model Router com Failover

```text
Você é um Engenheiro Principal de IA Aplicada e Sistemas Distribuídos em Rust.
Contexto arquitetural fixado:
- Aplicativo pessoal em Rust + Tauri v2 (prioridade macOS), local-first, arquitetura hexagonal com baixo acoplamento.
- `core-stt`, `core-diarization` e `core-router` fazem parte do Core Reutilizável (compilam e rodam de forma independente como biblioteca Rust e CLI headless, consumindo chunks do `core-audio` e publicando eventos no `core-bus`).

Crie uma Especificação Técnica (RFC) ultra-densa para `core-stt`, `core-diarization` e `core-router` cobrindo:
1. Integração nativa do Apple Speech no macOS: `SpeechAnalyzer` / `SpeechTranscriber` (macOS 26+) com fallback para `SFSpeechRecognizer` on-device (macOS 14–15), incluindo ponte Swift ↔ Rust, checagem de idiomas suportados e streaming de hipóteses parciais vs finais.
2. Motores open source locais executados em workers isolados (para devolver 100% da RAM ao SO após o uso): `whisper-rs` (`whisper.cpp` com CoreML/Metal/CUDA/Vulkan) e NVIDIA Parakeet (`sherpa-rs` / `ort` ONNX), com gerenciador de download e verificação SHA-256.
3. Diarização híbrida: separação física de canais (Mic = Eu vs Sistema = Remoto) + embeddings acústicos (`pyannote`/ONNX) + banco local de *voiceprints* persistentes entre reuniões (estilo Biscotti) e injeção de vocabulário customizado (*hotwords*).
4. Model Router unificado (reutilizável tanto por `core-stt` quanto por `mod-summarizer` para LLMs): traits Rust, roteamento por idioma/privacidade/latência, Circuit Breaker (`Closed`/`Open`/`Half-Open`), taxonomia de códigos HTTP/erro para failover imediato vs retry exponencial com jitter, e fila durável em SQLite garantindo zero perda de áudio/transcrição mesmo offline.
5. Inclua diagramas de fluxo, schemas TOML/JSON de configuração do Router e interfaces/traits Rust de produção.
```

---

### Prompt 3 — Módulo Independente: Voice Studio (Recursos do Voicebox: Clonagem, Voice Design, TTS e Histórias)

```text
Você é um Arquiteto de Software especialista em sistemas híbridos Rust + ML de áudio (TTS / Voice Cloning).
Contexto arquitetural fixado:
- Aplicativo pessoal em Rust + Tauri v2 (prioridade macOS) com Core Reutilizável (`core-audio`, `core-stt`, `core-storage`, `core-bus`).
- `mod-voice-studio` é um módulo consumidor **desacoplado** que traz os recursos do `jamiepine/voicebox` (clonagem ~10s, Voice Design por texto, Qwen3-TTS/Kokoro/Chatterbox/OmniVoice/TADA, timeline multi-track para histórias/audiobooks M4B/MP3) sem poluir nem engordar o Core.

Crie uma Especificação Técnica (RFC) ultra-densa para `mod-voice-studio` e `mod-dictation` cobrindo:
1. Arquitetura em 3 camadas plugáveis: (A) TTS leve embutido em Rust+ONNX (`kokoro-onnx`/`sherpa-onnx` sem Python), (B) Sidecar local sob demanda (ambiente Python/MLX/CUDA isolado via `uv` com auto-shutdown por ociosidade para liberar RAM/VRAM), e (C) Bridge para instância remota do Voicebox ou APIs cloud via `core-router`.
2. Integração limpa com o Core: como a clonagem *zero-shot* reutiliza `core-stt` para auto-transcrever a amostra de 10s, como o "Meeting-to-Podcast" consome `summary.md` via `core-storage`/`core-bus`, e como `mod-dictation` reutiliza `core-audio` + `core-stt` via atalho global.
3. Contrato da API local (OpenAI-compatible `/v1/audio/speech` + endpoints de perfis, clone e Voice Design) e exposição via `mod-mcp` (servidor MCP).
4. Modelo de dados e arquitetura do Editor Timeline Multi-Track para criação de Histórias, Roteiros multi-personagem e Audiobooks com capítulos (MP3/M4B).
5. Requisitos de hardware (Apple Silicon MLX vs CUDA/CPU), consumo de disco/VRAM por engine e fluxo de ativação sob demanda.
```

---

### Prompt 4 — Módulos de Storage do Core, Templates, Conversor MD → PDF/DOCX/+ e Agendador de Exportação

```text
Você é um Arquiteto Backend Rust especialista em sistemas locais de arquivos, geração de documentos e scheduling resiliente.
Contexto arquitetural fixado:
- Aplicativo pessoal em Rust + Tauri v2 (prioridade macOS), local-first, instalação com admin permitida + modo portátil opcional.
- Separação rígida de responsabilidades: `core-storage` (no Core) garante pastas locais legíveis com áudio + `transcript.txt` + `transcript.json` + índice SQLite FTS5; já `mod-summarizer`, `mod-converter` e `mod-scheduler` são módulos desacoplados que consomem o Core via Event Bus ou leitura direta do storage.

Crie uma Especificação Técnica (RFC) ultra-densa para `core-storage`, `mod-summarizer`, `mod-converter` e `mod-scheduler` cobrindo:
1. Layout de pastas transparente (Filesystem-First) + SQLite (`rusqlite`, `FTS5` <1ms e `sqlite-vec`), schema completo de tabelas, escrita atômica anti-corrupção e contrato de eventos do `core-bus`.
2. `mod-summarizer`: fusão de notas manuais + transcrição + metadados do calendário, templates editáveis com `minijinja` + frontmatter YAML (Ata Executiva, 1:1, Técnico, Daily, etc.).
3. `mod-converter` (Universal Embutido, zero Pandoc/LaTeX/LibreOffice/Chromium): pipeline AST unificado (`comrak`/`pulldown-cmark`) → **Typst embutido em Rust (`typst` + `typst-pdf`)** com templates PDF profissionais + **`docx-rs`** para Word `.docx` + HTML, TXT, SRT e VTT. Deve funcionar tanto pós-reunião quanto como ferramenta standalone de conversão de qualquer arquivo `.md`.
4. `mod-scheduler`: motor cron em Tokio persistido em SQLite com *catch-up* pós-hibernação, exportação incremental por hash (áudio `.opus`/`.wav`/`.mp3`, `transcript.txt`, resumos `.md`/`.pdf`/`.docx`, `.zip`), destinos (pasta local/cloud-synced, S3/R2, SFTP, WebDAV, Webhook) e integração nativa via `LaunchAgent` (macOS), Task Scheduler (Win) e `systemd --user` (Linux) acionando o modo CLI headless.
5. Inclua schemas SQL completos, exemplos de templates MiniJinja + Typst e interfaces Rust.
```

---

### Prompt 5 — Módulo Independente: Integração de Calendários (EventKit, Google, Outlook, iCloud, iCal) e Automação

```text
Você é um Engenheiro de Integrações especialista em APIs de calendário, OAuth2 para apps desktop nativos e ecossistema Apple EventKit.
Contexto arquitetural fixado:
- Aplicativo pessoal multiplataforma em Rust + Tauri v2 (prioridade macOS), local-first.
- `mod-calendar` é um módulo totalmente desacoplado do Core: ele lê agendas, detecta reuniões e envia comandos/metadados (título, pauta, participantes) para o Core via `core-bus`, sem que o Core dependa de calendários para funcionar.

Crie uma Especificação Técnica (RFC) ultra-densa para `mod-calendar` cobrindo:
1. Trait unificada `CalendarProvider` e modelo normalizado de eventos (expansão de recorrências `RRULE`, fusos IANA, participantes/organizadores e detecção de URLs de reunião Zoom/Meet/Teams/Webex).
2. Implementação por provedor:
   - macOS nativo via **EventKit** (ponte Swift → Rust) como integrador universal rápido para contas iCloud/Google/Outlook já conectadas no macOS.
   - **Google Calendar API v3** via OAuth 2.0 PKCE loopback `127.0.0.1` + `syncToken`.
   - **Microsoft Outlook / Graph API** via OAuth 2.0 PKCE + Delta Queries.
   - **iCloud CalDAV** (`caldav.icloud.com` + App-Specific Password) para Windows/Linux.
   - **iCal (`.ics` / `webcal://`)** remoto (com `ETag`) e local.
3. Armazenamento seguro de tokens/credenciais (macOS Keychain, Windows Credential Manager, Linux Secret Service via `keyring`).
4. Motor de automação: disparo de gravação (notificação discreta ou auto-start), injeção dos nomes dos participantes no glossário do `core-stt` e na diarização, e auto-stop inteligente ao encerrar áudio da chamada.
```

---

### Prompt 6 — Build, Setup Local com Admin (Certificado Self-Signed / TCC), Modo Portátil e Segurança

```text
Você é um Engenheiro de Release, Segurança Desktop e DevOps especialista em Tauri v2, macOS Code Signing/TCC, Windows e Linux.
Contexto arquitetural fixado:
- Aplicativo pessoal em Rust + Tauri v2 (prioridade macOS) para uso exclusivo nas próprias máquinas do usuário.
- Instalação com privilégios de admin permitida para setup limpo e estável, mantendo suporte opcional a modo portátil (execução direta do compilado sem instalar).
- Estrutura modular com binário CLI headless do Core (`meuapp-core`) + app GUI stealth Tauri (`MeuApp.app`).

Crie uma Especificação Técnica (RFC) ultra-densa para build, instalação, portabilidade e segurança cobrindo:
1. Automação completa de assinatura local no **macOS** com certificado *Self-Signed* persistente no Keychain (script `openssl` + `security import` + trust de Code Signing + `codesign --force --deep --options runtime`) garantindo **zero perda de permissões TCC** (Microfone, Process Tap, EventKit, Accessibility) entre recompilações, sem conta paga Apple Developer.
2. Script de instalação idempotente com admin (`/Applications/MeuApp.app`, remoção de quarantine, registro opcional de `LaunchAgent` e link simbólico da CLI em `/usr/local/bin`) + configuração completa de `tauri.conf.json`, `Info.plist` (`LSUIElement=true`) e `entitlements.plist`.
3. Design do Modo Portátil opcional (detecção via `KAGE_KOE_DATA_DIR` / `portable.mode` / `./data`) + empacotamento equivalente para Windows (NSIS + `.zip` portátil) e Linux (`AppImage` + tarball).
4. Segurança local de dados sensíveis: criptografia opcional em repouso (SQLCipher / `age` para gravações e transcrições confidenciais) e cofre seguro de API keys.
5. Pipeline de build reprodutível (`justfile` / Makefile local + GitHub Actions opcional) compilando Rust + ponte Swift + frontend em um único comando.
```

---

### Prompt 7 — Prompt Consolidador Final (Para Unificar os 6 Relatórios em um Blueprint Executável)

```text
Você é um Chief Architect responsável por consolidar 6 RFCs técnicas em um Master Architecture Blueprint e Plano de Execução pronto para engenharia.

Contexto travado:
- Aplicativo pessoal multiplataforma (prioridade macOS) em Rust + Tauri v2, local-first, zero-bot.
- Instalação local com admin permitida (certificado self-signed macOS para TCC permanente) + modo portátil opcional.
- Stealth máximo no Dock (`LSUIElement`) e em compartilhamento de tela (camadas + headless/auto-hide).
- Arquitetura estritamente modular com baixo acoplamento: Micro-Core Reutilizável (`core-audio`, `core-vad`, `core-stt`, `core-diarization`, `core-router`, `core-storage`, `core-bus`) + Módulos Consumidores Independentes (`mod-summarizer`, `mod-converter`, `mod-scheduler`, `mod-calendar`, `mod-voice-studio`, `mod-dictation`, `mod-mcp`, `app-ui`).

Abaixo estão os 6 relatórios detalhados (RFC 1 a RFC 6):

[COLE AQUI OS 6 RELATÓRIOS — RFC 1 a RFC 6]

Sua tarefa:
1. **Auditoria de Acoplamento & Resolução de Conflitos:** Verifique rigorosamente se algum módulo externo vazou dependências para dentro do Core, resolva conflitos de crates/formatos/concorrência entre as 6 RFCs e registre as decisões finais (ADRs).
2. **Arquitetura Unificada do Monorepo Cargo + Tauri + Swift:** Defina a árvore exata de diretórios/crates, grafo de dependências permitido (garantindo que o Core compile isoladamente com `cargo test -p core-*`), contratos do `core-bus` e comandos/eventos IPC do Tauri.
3. **Modelo de Dados Mestre:** Consolide o schema SQLite unificado, o contrato JSON/TXT/MD em disco e a lista completa de eventos de domínio.
4. **Matriz de Riscos Técnicos & Mitigações:** Classifique os 10 maiores riscos (TCC silencioso no macOS, ScreenCaptureKit vs stealth, gestão de VRAM/RAM dos workers ML, falhas de OAuth/CalDAV) com mitigação verificável.
5. **Roadmap de Implementação Incremental:** Quebre em marcos executáveis começando pelo **Core Headless Testável (Marco 0)** → **Stealth App macOS + Apple Speech/Whisper (Marco 1)** → **Router + Templates + Conversor Typst/DOCX + Scheduler (Marco 2)** → **Calendários + Win/Linux (Marco 3)** → **Voice Studio/Voicebox + Ditado Global + MCP (Marco 4)**, com Definition of Done objetivo para cada marco.
```
