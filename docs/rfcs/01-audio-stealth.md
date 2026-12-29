# RFC 01 — Captura de Áudio Multiplataforma, Pipeline Lock-Free, Stealth Máximo e Permissões

> [!IMPORTANT]
> **Precedência (2026-12-06):** em qualquer divergência, prevalecem a [RFC 07 — Master Blueprint](07-master-blueprint.md) (decisões §1.2, §6.1, §6.1.2 e desvios §6.1.1) e os ADRs [0004](../adrs/0004-cli-split-and-swiftpm-partitioning.md)–[0008](../adrs/0008-hybrid-calendar-integration.md). Os achados desta RFC e a errata pendente estão em [`validation-and-improvements.md`](validation-and-improvements.md). Já divergem da implementação: anel `PcmPacket` com formato em banda, backend síncrono, mic via IOProc HAL com `MicDeviceSelection`, aggregate ancorado nos alto-falantes embutidos (ABI v3) e WAV → FLAC.

- **Status:** Draft
- **Data:** 2026-12-04
- **Crates / Componentes:** `kage-core-audio`, `kage-core-vad`, `kage-core-bus`, `native/macos-bridge` (`KageMacAudio`, `KageMacStealth`), `apps/desktop/src-tauri` (`app-stealth`)
- **ADRs Relacionados:** [ADR-0001](../adrs/0001-rust-tauri-hexagonal-core.md), [ADR-0002](../adrs/0002-macos-core-audio-tap-and-stealth.md), [ADR-0003](../adrs/0003-self-signed-local-codesign-tcc.md)
- **Prompt Origem:** [01-audio-stealth.prompt.md](01-audio-stealth.prompt.md)
- **Documento Mestre:** [00-master-architecture-report.md](../architecture/00-master-architecture-report.md)

---

## 1. Contexto, Drivers de Decisão e Fronteira Hexagonal

### 1.1 Declaração da Decisão

O `kage-koe` (影声) é um aplicativo desktop pessoal, **local-first**, **zero-bot** e de **stealth máximo** construído em Rust + Tauri v2, com prioridade para **macOS 14.2+** e portabilidade para **Windows 10/11** e **Linux**. Esta RFC especifica em nível implementável:

1. A arquitetura de captura de áudio *OS-level* (microfone + saída de áudio do sistema) no macOS (`AudioHardwareCreateProcessTap` / `CATapDescription`), Windows (WASAPI Loopback + Application Loopback por PID) e Linux (PipeWire nativo + fallback PulseAudio `.monitor`).
2. O pipeline assíncrono em Rust de consumidor duplo (*dual-consumer*), com anel SPSC *lock-free* no callback de tempo real, gravação contínua em disco resiliente a *crash* (`.opus.part` / `.wav.part`), *resampling* para 16 kHz mono e Silero ONNX VAD (`kage-core-vad`), desacoplado via traits e `kage-core-bus` para reuso direto entre reuniões (`CaptureMode::MeetingDualTrack`), ditado global (`CaptureMode::MicOnly`) e clonagem de voz (`kage-mod-voice-studio`).
3. A camada `app-stealth` para invisibilidade no Dock / barra de tarefas / alternador de janelas e mitigação em camadas contra captura de tela (incluindo a limitação conhecida do `ScreenCaptureKit` no macOS 15+ e macOS 26+).
4. Os contratos concretos de traits Rust, `CoreCommand`/`CoreEvent`, interface C-ABI Swift ↔ Rust, manifestos (`Info.plist`, `entitlements.plist`, `tauri.conf.json`, `capabilities/default.json`) e o plano de testes.

> [!NOTE]
> **Diagrama Editável:** Os diagramas normativos desta RFC estão embarcados em Mermaid abaixo. Caso o repositório adote diagrama Excalidraw complementar na fase de consolidação (RFC 07), ele deverá ser vinculado em `docs/architecture/01-audio-stealth.excalidraw`.

### 1.2 Restrições Fixadas e Drivers Arquiteturais

| Categoria | Restrição / Driver | Impacto Direto no Design |
| :--- | :--- | :--- |
| **Escopo e Privilégios** | Uso pessoal nas máquinas do autor; instalação com privilégio admin permitida (`scripts/install-macos.sh`) + modo portátil opcional (`portable.mode` / `KAGE_KOE_DATA_DIR`). | Permite assinatura persistente com certificado *self-signed* (`KageKoe Local Dev`) no Keychain para nunca resetar TCC, sem exigir driver de áudio virtual externo nem conta Apple Developer. |
| **Zero-Bot & Zero-Indicador** | Não ingressar como participante/bot e não acionar o indicador obrigatório de gravação de tela do `ScreenCaptureKit` no macOS. | Proíbe `ScreenCaptureKit` para captura de áudio no macOS; impõe `AudioHardwareCreateProcessTap` (`NSAudioCaptureUsageDescription`). |
| **Tempo Real Determinístico** | Zero pausas de GC, zero alocação de heap, zero `Mutex` bloqueante e zero I/O no thread de callback do SO. | Impõe ponte C-ABI pura no macOS, buffers circulares SPSC *lock-free* (`rtrb`), pré-alocação no `start()` e *drop counter* atômico em backpressure extremo. |
| **Anti-Perda de Áudio** | Áudio bruto deve ser persistido incrementalmente em disco *antes* de qualquer inferência VAD/STT ou chamada de rede. | Impõe *fan-out* dual-consumer: Consumer A grava em disco continuamente com *flush* periódico; Consumer B executa *resampling* + VAD + envio ao STT. |
| **Licenciamento Clean-Room** | `Biscotti` usa PolyForm Perimeter 1.0.1 (não copiar código). `Humla`, `Voicebox`, `Anarlog` (app) e `Meetily` (Community) são MIT. | Separação física de canais (`LocalMic` vs `SystemAudio`) e isolamento de memória seguem design *clean-room* próprio alinhado aos contratos do repositório. |

### 1.3 Fronteira Hexagonal Inviolável (Anel Interno vs. Anel Externo)

Conforme `AGENTS.md` e `ADR-0001`, a separação entre o **Core Reutilizável (`crates/core/*`)** e os **Módulos Consumidores / Shell (`crates/modules/*` + `apps/desktop`)** é absoluta:

- **`kage-core-bus`, `kage-core-audio` e `kage-core-vad` pertencem ao Anel Interno (`crates/core/*`).** Nenhuma dessas crates pode depender de Tauri, `AppKit`, `NSPanel`, `kage-mod-dictation`, `kage-mod-voice-studio`, motores PDF/DOCX ou calendários. Todas devem compilar e executar testes isoladamente via `cargo test -p 'kage-core-*'`, bem como servir diretamente ao binário *headless* `kage-core-cli`.
- **`app-stealth` vive EXCLUSIVAMENTE em `apps/desktop/src-tauri` + target Swift `KageMacStealth`**, **NUNCA** em `kage-core-audio`.
- **Divisão obrigatória de targets em `native/macos-bridge/Package.swift`:**
  - O stub inicial em `native/macos-bridge/Package.swift` declara um único target `KageMacBridge` (com `ProcessTapCapture.swift` e `StealthWindow.swift`).
  - Para preservar a fronteira hexagonal sem arrastar `AppKit` ou `EventKit` para dentro de `kage-core-audio` (ou do CLI *headless* `kage-core-cli`), esta RFC determina a cisão de `native/macos-bridge/Package.swift` em produtos estáticos independentes:
    1. **`KageMacAudio`** (`Sources/KageMacAudio/`): linka exclusivamente `CoreAudio`, `AudioToolbox`, `AVFoundation` e `Foundation` — **zero dependência de `AppKit` ou `EventKit`**. Linkado pelo `build.rs` de `kage-core-audio` somente em `target_os = "macos"`.
    2. **`KageMacStealth`** (`Sources/KageMacStealth/`): linka `AppKit`, `CoreGraphics` e `Foundation`. Linkado exclusivamente pelo `build.rs` de `apps/desktop/src-tauri` (`kage-koe-desktop`).
    3. *(Escopo de RFCs futuras)* `KageMacSpeech` (para `kage-core-stt`) e `KageMacEventKit` (para `kage-mod-calendar`).

```mermaid
flowchart TD
    subgraph CoreRing ["ANEL INTERNO — crates/core/* (Zero Tauri / Zero AppKit / Zero UI)"]
        direction TB
        KMA["native/macos-bridge: KageMacAudio (CoreAudio, AudioToolbox, AVFoundation)"]
        KCA["kage-core-audio (AudioCaptureBackend, SPSC rtrb, DiskRecorder, Rubato)"]
        KCV["kage-core-vad (Silero ONNX VAD via ort, SpeechSegmenter)"]
        KCB["kage-core-bus (CoreEvent, CoreCommand, EventBus, CaptureMode)"]
        KCC["kage-core-cli (Binário headless kage-core)"]
        KCS["kage-core-stt & kage-core-storage"]

        KMA -- "C-ABI FFI (cfg macOS)" --> KCA
        KCA -- "Frames 16kHz Mono" --> KCV
        KCV -- "VadSpeechChunk (mpsc)" --> KCS
        KCA -- "AudioSilenceWarning / Status" --> KCB
        KCC -- "Comandos diretos" --> KCA
        KCC -- "Assina eventos" --> KCB
    end

    subgraph OuterRing ["ANEL EXTERNO — apps/desktop & crates/modules/*"]
        direction TB
        KMS["native/macos-bridge: KageMacStealth (AppKit, NSPanel, CoreGraphics)"]
        APP["apps/desktop/src-tauri (app-stealth, Tray, Hotkeys, Panic Hide)"]
        MOD["kage-mod-dictation & kage-mod-voice-studio"]

        KMS -- "C-ABI FFI (cfg macOS)" --> APP
        APP -- "CoreCommand / CoreEvent" --> KCB
        MOD -- "Reusa CaptureMode::MicOnly" --> KCA
        MOD -- "Escuta CoreEvent" --> KCB
    end
```

---

## 2. Comparação de Alternativas

### 2.1 Captura de Áudio do Sistema e Microfone no macOS

#### Opções Avaliadas
- **Status Quo:** Uso de drivers virtuais de terceiros (ex.: BlackHole 2ch + *Multi-Output Device* manual no *Audio MIDI Setup*) ou ingresso de bot na reunião.
- **Alternativa A (Recomendada): `AudioHardwareCreateProcessTap` (`CATapDescription` + Private Aggregate Device) para áudio do sistema + stream independente (`AVAudioEngine` / Core Audio HAL / `cpal`) para microfone via `KageMacAudio`.**
- **Alternativa B: `ScreenCaptureKit` (`SCStream` com `capturesAudio = true` e vídeo dummy 2×2 px) via ponte Swift.**
- **Alternativa C (Descartada como primária): `AudioServerPlugIn` HAL driver próprio instalado em `/Library/Audio/Plug-Ins/HAL/`.**

#### Matriz Comparativa (Áudio macOS)

| Eixo de Avaliação | Status Quo (Driver Virtual / Bot) | Alternativa A: `AudioHardwareCreateProcessTap` + Mic Separado (Escolhida) | Alternativa B: `ScreenCaptureKit` (`SCStream`) | Alternativa C: `AudioServerPlugIn` HAL Customizado |
| :--- | :--- | :--- | :--- | :--- |
| **Arquitetura** | Redireciona saída global via dispositivo agregado manual do usuário ou injeta bot externo. | Tap nativo por `AudioObjectID` do processo ou global excl. próprio PID + Aggregate privado em memória; mic independente. | Stream de vídeo dummy + áudio em `SCStreamOutput`; dependente de janela/display no `SCShareableContent`. | Driver `.driver` carregado pelo `coreaudiod` do sistema operando em nível de sistema. |
| **Entrega (Delivery)** | Frágil; exige setup manual do usuário no Audio MIDI Setup. | Média complexidade em Swift/CoreAudio C-ABI; zero instalação de driver de kernel/HAL. | Baixa/média complexidade inicial em Swift, mas cheia de workarounds para vídeo dummy. | Alta complexidade (IPC Mach/XPC com `coreaudiod`, instalação root obrigatória, depuração difícil). |
| **Custo** | \$0 (OSS) ou licença comercial; alto custo de suporte. | \$0 com `KageKoe Local Dev`; zero dependências externas no bundle. | \$0 com `KageKoe Local Dev`. | \$0 técnico, alto custo de manutenção entre updates do macOS. |
| **Latência / Performance** | Baixa latência no driver, mas *sample rate* travado no conjunto agregado (degrada Bluetooth). | Latência HAL sub-10ms; sem framebuffers GPU/vídeo; mic separado preserva A2DP 48kHz quando mic for built-in/USB. | Overhead de compositor GPU/vídeo mesmo em 2×2 px; buffer jitter sob carga gráfica. | Baixíssima latência, porém exige roteamento global explícito. |
| **Segurança / TCC** | Quebra premissa zero-bot ou exige manipulação global de áudio; BlackHole não isola PID. | Pede apenas `NSAudioCaptureUsageDescription` (*System Audio Recording Only*); não expõe pixels da tela. | Exige permissão invasiva de **Gravação de Tela** (`Screen Recording`) e mostra pílula roxa/azul obrigatória na Menu Bar. | Exige privilégio root para gravar em `/Library/Audio/Plug-Ins/HAL/` e `killall coreaudiod` (inviabiliza modo portátil). |
| **Operação** | Usuário perde controle de volume/device no macOS com *Multi-Output Device*. | Transparente (`muteBehavior = .unmuted`); captura daemons sem janela (`callservicesd`, `avconferenced`). Requer watchdog TCC (silêncio 2s). | Falha em capturar daemons headless sem janela; alerta visível permanente compromete stealth. | Risco de derrubar todo o áudio do Mac se o plugin falhar; quebra modo portátil. |
| **Migração & Rollback** | Desinstalar kext/bundle e restaurar saída padrão. | Implementado atrás da trait `AudioCaptureBackend`; rollback ou troca de backend é 100% isolada em `kage-core-audio`. | Mesmo isolamento via trait, mas deixa entrada de permissão *Screen Recording* no banco TCC do usuário. | Requer script root de desinstalação e reinício do `coreaudiod`. |
| **Teardown & Ownership** | Sem lifecycle limpo por sessão. | Teardown determinístico: `AudioDeviceStop` -> `DestroyIOProcID` -> `DestroyAggregateDevice` -> `DestroyProcessTap`. Dono: Core Audio team (`kage-core-audio`). | `SCStream.stopCapture()` assíncrono sujeito a travamentos na desconexão de display. Dono: `kage-core-audio`. | Ciclo de vida acoplado ao sistema operacional. |

**Decisão:** Adotar a **Alternativa A** (`AudioHardwareCreateProcessTap`) para macOS 14.2+, mantendo a porta `AudioCaptureBackend` agnóstica de backend para permitir testes unitários com `MockAudioBackend` e backends nativos dedicados para Windows (WASAPI) e Linux (PipeWire/PulseAudio).

---

### 2.2 Estratégia de Stealth Visual e Presença no SO (`app-stealth`)

#### Opções Avaliadas
- **Status Quo:** Aplicativo desktop Tauri padrão (`ActivationPolicy::Regular`, janela normal sem proteção de conteúdo, presença no Dock / `Alt+Tab` / lista de janelas compartilháveis).
- **Alternativa A (Recomendada): Stealth em Camadas (`LSUIElement` + `ActivationPolicy::Accessory` + `NSPanel` não-ativável / `WDA_EXCLUDEFROMCAPTURE` + Operação 100% Headless por padrão + Panic Hide + Auto-Hide Watcher + Menu Bar Camaleão).**
- **Alternativa B: Daemon CLI puro sem nenhuma UI gráfica (`kage-core-cli` apenas).**
- **Alternativa C: Apenas `set_content_protected(true)` (`NSWindow.sharingType = .none`) em janela padrão do Tauri.**

#### Matriz Comparativa (Stealth)

| Eixo de Avaliação | Status Quo (App Desktop Comum) | Alternativa A: Stealth em Camadas + Headless Default (Escolhida) | Alternativa B: CLI Puro Sem UI | Alternativa C: Apenas `set_content_protected(true)` |
| :--- | :--- | :--- | :--- | :--- |
| **Arquitetura** | `NSWindow` regular + Dock icon. | Shell Tauri com `LSUIElement=true`, `Accessory`, `NSPanel`/`WDA_EXCLUDEFROMCAPTURE`, Menu Bar camaleão e UI fechada por padrão em chamadas. | Processo headless sem Menu Bar, sem preview de transcrição, sem editor Tiptap nem Voice Studio. | Janela regular com flag `sharingType = .none` / `WDA_EXCLUDEFROMCAPTURE`. |
| **Entrega (Delivery)** | Trivial (padrão do template Tauri). | Moderada; exige `KageMacStealth` (Swift), capabilities Tauri v2, atalhos globais e watcher de screen share. | Baixa para áudio; inviabiliza UX visual pós-reunião (notas manuais, timeline). | Baixa; apenas uma chamada na inicialização da janela. |
| **Custo** | \$0. | \$0; código próprio enxuto em `apps/desktop/src-tauri` e `KageMacStealth`. | \$0, mas sacrifica todo o produto visual. | \$0. |
| **Latência / Performance** | WebView sempre carregada (~80–180 MB RAM). | Em modo *headless* com janela oculta/fechada, zero custo de renderização WebView durante reuniões; Panic Hide < 16ms. | Menor consumo (~15–30 MB), mas sem interação visual imediata. | WebView visível consome GPU/compositor mesmo durante chamadas. |
| **Segurança / Exposição** | Exposição total no Dock, `Cmd+Tab`, lista de janelas e compartilhamento de tela inteira. | Máxima proteção possível no SO: zero exposição no Dock/`Cmd+Tab`; invisível no Windows; no macOS 15+/26 protege contra vazamento do `ScreenCaptureKit` via modo headless + auto-hide. | Invisibilidade visual total, porém zero feedback rápido de silêncio TCC ou notas. | **Falha crítica no macOS 15+/26:** `ScreenCaptureKit` em compartilhamento de tela inteira ignora `sharingType = .none` e expõe a janela aos participantes! |
| **Operação** | Usuário precisa minimizar manualmente antes de compartilhar tela. | Controle por atalhos globais (`Cmd+Shift+R`, `Cmd+Shift+H`, `Cmd+Shift+M`) + ícone camaleão discreto. | Difícil saber se houve erro de permissão TCC ou falha de rede durante a chamada sem olhar terminal. | Dá falsa sensação de segurança em compartilhamento de tela inteira no macOS Sequoia/Tahoe. |
| **Migração & Rollback** | N/A. | Configurável via `[stealth]` em `config/kage-koe.example.toml`; desabilitar `start_headless` ou `auto_hide_on_screen_share` reverte instantaneamente comportamento sem tocar no Core. | Exigiria construir UI separada depois. | Simples de atualizar para Alternativa A. |
| **Teardown & Ownership** | Padrão UI. | Contido exclusivamente em `apps/desktop/src-tauri` + `KageMacStealth`. Desacoplado de `kage-core-*`. | Contido em `kage-core-cli`. | Contido em `apps/desktop/src-tauri`. |

**Decisão:** Adotar a **Alternativa A** (`app-stealth` em camadas), mantendo `kage-core-cli` totalmente funcional em paralelo para automações agendadas e execução em terminal.

---

## 3. Especificação Técnica Detalhada

### 3.1 Captura Dual-Track no macOS 14.2+ (`AudioHardwareCreateProcessTap`) e Edge Cases

A ponte nativa `KageMacAudio` (`native/macos-bridge/Sources/KageMacAudio/`) implementa a captura de áudio no macOS usando exclusivamente frameworks de áudio (`CoreAudio`, `AudioToolbox`, `AVFoundation`, `Foundation`).

#### 3.1.1 Fluxo da Trilha de Sistema (`AudioChannelSource::SystemAudio`) via Process Tap

```mermaid
sequenceDiagram
    participant Rust as "kage-core-audio (MacOsProcessTapBackend)"
    participant Swift as "KageMacAudio (Swift C-ABI)"
    participant HAL as "Core Audio HAL (coreaudiod)"
    participant Ring as "SPSC RingBuffer (rtrb)"

    Rust->>Swift: kage_audio_tap_create(config, pcm_cb, event_cb, ctx)
    alt target_process_pids vazio
        Swift->>HAL: Translate PID proprio para AudioObjectID
        Swift->>Swift: CATapDescription(stereoGlobalTapButExcludeProcesses: [selfObj])
    else target_process_pids informado
        Swift->>HAL: Translate target PIDs para AudioObjectID[]
        Swift->>Swift: CATapDescription(stereoMixdownOfProcesses: targetObjs)
    end
    Swift->>HAL: AudioHardwareCreateProcessTap(tapDesc, &tapID)
    Swift->>HAL: AudioObjectGetPropertyData(tapID, kAudioTapPropertyFormat)
    Swift->>HAL: Ler DefaultOutputDeviceUID para ancorar clock
    Swift->>HAL: AudioHardwareCreateAggregateDevice(private=true, tapList=[tapID], mainClock=outputUID)
    Swift->>HAL: AudioDeviceCreateIOProcID(aggID, rt_audio_proc, ctx)
    Swift-->>Rust: KageAudioTapHandle + formato real

    Rust->>Swift: kage_audio_tap_start(handle)
    Swift->>HAL: AudioDeviceStart(aggID, ioProcID)

    loop Thread Real-Time Core Audio (Zero alocacao / Zero Mutex)
        HAL->>Swift: rt_audio_proc(inInputData, inTimeStamp)
        Swift->>Rust: pcm_cb(SystemAudio, sr, ch, frames, ptr, ns)
        Rust->>Ring: push_slice_lock_free (ou incrementa dropped_frames)
    end

    Note over HAL,Swift: Listener kAudioHardwarePropertyDefaultOutputDevice
    HAL-->>Swift: Default output mudou (ex. Speakers -> AirPods)
    Swift->>Swift: Reconstroi AggregateDevice na fila de controle (fora do RT thread)
    Swift-->>Rust: event_cb(DeviceChanged, new_sample_rate)

    Rust->>Swift: kage_audio_tap_stop / kage_audio_tap_destroy
    Swift->>HAL: AudioDeviceStop -> DestroyIOProcID -> DestroyAggregateDevice -> DestroyProcessTap
```

**Regras Críticas de Implementação do Core Audio Process Tap:**

1. **Descoberta de Processos (`kAudioHardwarePropertyTranslatePIDToProcessObject`):**
   - Para evitar eco de TTS local ou sons do próprio `KageKoe` durante uma chamada, o modo global obtém `ProcessInfo.processInfo.processIdentifier`, traduz para `AudioObjectID` via `AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyTranslatePIDToProcessObject, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)` e instancia `CATapDescription(stereoGlobalTapButExcludeProcesses: [selfObjectID])`.
   - Quando `CaptureConfig.target_process_pids` for não-vazio (ex.: PIDs explícitos de Zoom, Google Chrome/Meet, Microsoft Teams ou `callservicesd`), traduz cada PID válido e usa `CATapDescription(stereoMixdownOfProcesses: targetObjectIDs)`. Se um PID morrer durante a chamada, um `ProcessMonitor` (`DispatchSource.makeProcessexit` / `kqueue`) notifica `event_cb` e opcionalmente faz fallback para global tap.
2. **Propriedades Obrigatórias de `CATapDescription`:**
   - `uuid = UUID()` único por sessão.
   - `name = "KageKoe-Tap-\(uuid.uuidString)"`.
   - `muteBehavior = .unmuted` — **mandatório** para que o usuário continue ouvindo os participantes normalmente.
   - `isPrivate = true` — impede exposição do tap como dispositivo público do sistema.
   - `isExclusive`: `true` ao usar `stereoGlobalTapButExcludeProcesses` (exclusão por lista) e `false` ao usar `stereoMixdownOfProcesses` (inclusão por lista).
3. **Criação do Private Aggregate Device & Ancoragem de Clock:**
   - `CATapDescription` expõe um `tapID`, mas o `IOProc` é anexado a um **Aggregate Device privado** criado via `AudioHardwareCreateAggregateDevice(descDict as CFDictionary, &aggregateDeviceID)`:
     - `kAudioAggregateDeviceNameKey`: `"KageKoeAgg-\(uuid.uuidString)"`
     - `kAudioAggregateDeviceUIDKey`: `"dev.miyake.kagekoe.agg.\(uuid.uuidString)"`
     - `kAudioAggregateDeviceIsPrivateKey`: `true` (invisível no *Audio MIDI Setup* e nos menus de sistema).
     - `kAudioAggregateDeviceIsStackedKey`: `false`
     - `kAudioAggregateDeviceTapAutoStartKey`: `true`
     - `kAudioAggregateDeviceTapListKey`: `[[kAudioSubTapUIDKey: tapDesc.uuid.uuidString, kAudioSubTapDriftCompensationKey: true]]`
   - **Ancoragem de Clock:** Um Aggregate Device que contém *apenas* um sub-tap sem sub-dispositivo de relógio pode falhar ou parar callbacks quando não há driver de clock ou quando o dispositivo de saída padrão muda. Por isso, deve-se consultar `kAudioHardwarePropertyDefaultOutputDevice` -> obter seu UID (`kAudioDevicePropertyDeviceUID`) e configurar `kAudioAggregateDeviceMainSubDeviceKey` + `kAudioAggregateDeviceClockDeviceKey` (com `kAudioAggregateDeviceSubDeviceListKey` apenas se necessário para o clock ou mantendo o tap como fonte de entrada exclusiva e `kAudioSubTapDriftCompensationKey = true`). Quando o output default muda, uma fila serial de controle (`DispatchQueue(label: "dev.miyake.kagekoe.audio.ctrl")`) destrói e recria o Aggregate Device mantendo o mesmo `tapID` (ou recriando ambos atomicamente) em < 150 ms.
4. **Callback RT Sem Swift Runtime / ARC:**
   - Preferir `AudioDeviceCreateIOProcID` com função C estática (`@convention(c)`) recebendo `inClientData` (`UnsafeMutableRawPointer` para struct C sem ARC), em vez de closure Swift capturando objetos (`AudioDeviceCreateIOProcIDWithBlock`), garantindo zero retain/release, zero locks de Objective-C e zero alocações no thread de prioridade *Time-Constraint* do Core Audio.
   - O callback lê o `AudioBufferList` de entrada (`inInputData`), normaliza `Float32` intercalado (ou converte `Int16`/`Int32` caso o formato negociado em `kAudioTapPropertyFormat` não seja float32 — embora taps HAL entreguem `kAudioFormatLinearPCM` `Float32`) e invoca diretamente `pcm_cb` no lado Rust, que empurra para o SPSC `rtrb`.

#### 3.1.2 Fluxo Independente do Microfone (`AudioChannelSource::LocalMic`)

> **Decisão de 2026-12-24 (RFC 07 §6.1.2):** o padrão passa a ser o dispositivo de entrada padrão do sistema, headset incluído. O item 1 abaixo continua explicando por que os streams são separados, mas preservar o A2DP deixa de ser o comportamento padrão.

O microfone **NÃO** é inserido dentro do mesmo Aggregate Device do Process Tap. Ele roda em um stream independente (`AVAudioEngine.inputNode` ou `AudioUnit` HAL / `cpal` CoreAudio) pelos seguintes motivos arquiteturais:
1. **Preservação de Qualidade Bluetooth (A2DP vs. HFP/SCO):** Se o usuário ouve a reunião em fones Bluetooth (A2DP 48 kHz) e usa o microfone do MacBook ou USB, incluir ambos em um único Aggregate Device ou ativar `VoiceProcessingIO` força ou desalinha taxas de amostragem. Em streams independentes, o Process Tap captura saída A2DP em 48 kHz limpos enquanto o mic captura em 48 kHz limpos.
2. **Separação Física Exata de Canais:** `LocalMic` e `SystemAudio` chegam com `AudioChannelSource` distinto para diarização física determinística ("Você" vs "Participantes Remotos") e gravação dual-track sem cancelamento destrutivo.
3. **Reuso para `CaptureMode::MicOnly`:** `kage-mod-dictation` e `kage-mod-voice-studio` iniciam somente o stream de microfone, **nunca** disparando o prompt TCC de *System Audio Recording* (`NSAudioCaptureUsageDescription`).

#### 3.1.3 Matriz de Edge Cases: `AudioHardwareCreateProcessTap` vs. `ScreenCaptureKit`

| Cenário / Edge Case | Comportamento `ScreenCaptureKit` (`SCStream`) | Comportamento `AudioHardwareCreateProcessTap` (`KageMacAudio`) | Estratégia de Tratamento no `kage-core-audio` |
| :--- | :--- | :--- | :--- |
| **Indicador de Gravação na Menu Bar** | Exibe **pílula roxa/azul obrigatória de Gravação de Tela** durante toda a chamada (impossível ocultar por API). | **Zero indicador de gravação de tela.** (Apenas o ponto laranja nativo do macOS para Microfone se o mic estiver ativo). | Uso exclusivo de Process Tap; `ScreenCaptureKit` proibido para áudio. |
| **Permissão TCC Exigida** | *Screen & System Audio Recording* (assustador e invasivo). | *System Audio Recording Only* (`NSAudioCaptureUsageDescription`). | Assinatura persistente com `KageKoe Local Dev` (`ADR-0003`) mantém TCC válido entre recompilações. |
| **Daemons de Chamada sem Janela (`callservicesd`, `avconferenced`, WebRTC helpers)** | `SCContentFilter` exige janelas/apps visíveis; frequentemente perde áudio de chamadas FaceTime/Continuity Handoff roteadas por `callservicesd`. | Captura no nível HAL por `AudioObjectID` de processo (inclusive daemons sem UI) ou global tap excluindo apenas `self`. | `CATapDescription` suporta `callservicesd` diretamente ou modo global exclusivo. |
| **Mudança de Dispositivo de Saída Default (ex.: Monitor HDMI -> AirPods)** | `SCStream` pode congelar ou exigir reinício completo da sessão de captura de tela. | `IOProc` do Aggregate Device pode parar de receber frames ou sofrer clock drift se ancorado ao device antigo. | Listener em `kAudioHardwarePropertyDefaultOutputDevice` reconstrói o Aggregate Device em background (< 150ms) e emite `CoreEvent::AudioDeviceSwitched` sem encerrar a sessão nem perder arquivo em disco. |
| **Bluetooth HFP/SCO (16 kHz) vs. A2DP (48 kHz)** | Taxa fixa configurada no `SCStreamConfiguration` (resampling feito internamente pela Apple, mas sujeito a dropouts na transição). | Quando usuário seleciona o **mic** do próprio fone Bluetooth, o perfil muda dinamicamente de A2DP (48 kHz) para HFP/SCO (16 kHz ou 8 kHz), disparando `kAudioDevicePropertyNominalSampleRate` / `kAudioStreamPropertyPhysicalFormat`. | Listener de `NominalSampleRate` + `AudioFrame.sample_rate_hz` variável por bloco; o `RubatoResampler` detecta mudança de taxa de entrada e reconfigura o filtro para 16 kHz mono sem reiniciar a sessão. |
| **Unplug Abrupto de Headset USB / Thunderbolt** | Pode falhar `SCStream` com erro genérico `SCStreamErrorAttemptToStartStreamState`. | `kAudioDevicePropertyDeviceIsAlive` vai a `0` no device de mic ou saída. | Listener em `kAudioDevicePropertyDeviceIsAlive` pausa leitura daquele device, aguarda 100ms pelo novo default do macOS e reconecta automaticamente; notifica via `CoreEvent` se nenhum dispositivo restar. |
| **Bloqueio Silencioso de Permissão TCC** | Retorna erro explícito `SCStreamErrorUserDeclined` antes de entregar áudio. | **Armadilha crítica:** `AudioHardwareCreateProcessTap` frequentemente retorna `noErr` (`0`) e entrega **buffers de zeros puros (`0.0f32`)** quando TCC foi negado ou invalidado! | Watchdog automático de silêncio absoluto (2s) descrito em 3.1.4. |

#### 3.1.4 Watchdog de Silêncio Absoluto TCC (`is_absolute_silence`)

> **T42 (2026-12-24, RFC 07 §6.1.1):** além do alarme inicial descrito abaixo, 10 s de zeros depois de já ter havido som geram um aviso neutro, que não fala em permissão.

Quando o usuário nega *System Audio Recording Only* ou quando o *Designated Requirement* do binário muda (por exemplo, rodando build *ad-hoc* sem `KageKoe Local Dev`), o Core Audio Process Tap entrega amostras exatamente iguais a `0.0f32` (`0x00000000`).

**Algoritmo e Máquina de Estados do Watchdog (`TccSilenceWatchdog`):**
1. A função pura existente `kage_core_audio::is_absolute_silence(samples: &[f32]) -> bool` (`!samples.is_empty() && samples.iter().all(|s| *s == 0.0)`) é executada pelo `AudioIngestWorker` **fora do callback RT** (logo após drenar o SPSC `rtrb`), em cada canal ativo (`SystemAudio` e `LocalMic`).
2. O watchdog mantém por canal:
   - `consecutive_zero_ms: u64`
   - `ever_saw_nonzero: bool`
   - `warning_emitted: bool`
   - Limite configurável `CaptureConfig.silence_tcc_watchdog_ms` (padrão `2_000` ms).
3. **Distinção Crítica entre Silêncio Natural vs. Bloqueio TCC:**
   - **No `LocalMic`:** Microfones reais quase sempre contêm ruído térmico / quantização (`|s| ~ 1e-6`), e o macOS oferece `AVCaptureDevice.authorizationStatus(for: .audio)` — portanto zeros exatos por `>= 2_000 ms` combinados com status diferente de `.authorized` (ou zero absoluto contínuo em hardware) caracterizam falha imediata `AudioError::PermissionOrSilence` ou aviso claro.
   - **No `SystemAudio`:** Se o usuário iniciar a gravação *antes* de alguém entrar na reunião ou antes de qualquer app reproduzir áudio, o Process Tap **legitimamente** pode entregar zeros exatos por alguns segundos! Por isso:
     - Ao atingir `consecutive_zero_ms >= silence_tcc_watchdog_ms` *e* `!ever_saw_nonzero`, o pipeline **NÃO aborta destrutivamente a gravação em disco** por padrão. Em vez disso, publica `CoreEvent::AudioSilenceWarning { session_id, channel: AudioChannelSource::SystemAudio, message }` no `EventBus` informando possível bloqueio TCC em *System Settings -> Privacy & Security -> System Audio Recording Only*.
     - Se um modo estrito (`strict_tcc_fail: bool`, útil para testes/diagnóstico CLI) estiver ativo ou se `kage_audio_check_tcc_status` confirmar negação explícita quando disponível no SDK, retorna `Err(AudioError::PermissionOrSilence(...))`.
     - Assim que qualquer amostra `!= 0.0` for observada no canal (`ever_saw_nonzero = true`), o alarme inicial de TCC é desarmado para aquela sessão (evitando falsos positivos quando a chamada fica em silêncio no meio da reunião).

---

### 3.2 Captura Multiplataforma Equivalente: Windows e Linux

#### 3.2.1 Windows 10/11 (`WinWasapiBackend` via crate `windows`)

No Windows, o backend usa **Win32 WASAPI diretamente** (zero drivers virtuais, zero privilégio admin, compatível com modo portátil):

1. **System Audio (`AudioChannelSource::SystemAudio`) — Dois Modos Selecionáveis:**
   - **Modo A — Process Application Loopback por PID (Windows 10 Build 20348+ / Windows 11):**
     - Ativado quando `CaptureConfig.target_process_pids` não é vazio e `RtlGetVersion` confirma `dwBuildNumber >= 20348`.
     - Utiliza `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&prop_variant), &completion_handler)` passando `AUDIOCLIENT_ACTIVATION_PARAMS`:
       - `ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`
       - `ProcessLoopbackParams.TargetProcessId = pid`
       - `ProcessLoopbackParams.ProcessLoopbackMode = PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` (captura toda a árvore de processos filhos — essencial para apps multi-processo como Chrome/Google Meet, Electron/Teams e Zoom!).
     - **Requisito crítico de API:** `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK` **não suporta** `IAudioClient::GetMixFormat()`. Deve-se fornecer explicitamente um `WAVEFORMATEXTENSIBLE` em IEEE Float 32-bit, 48.000 Hz, 2 canais no `IAudioClient::Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK, ...)`.
     - Se múltiplos PIDs forem fornecidos, instancia um `IAudioClient` por PID alvo (ou ativa um mixador leve no `AudioIngestWorker`) para somar apenas os processos selecionados sem gravar notificações do sistema ou música de fundo.
   - **Modo B — Device Loopback Global (`AUDCLNT_STREAMFLAGS_LOOPBACK` — Windows 10 < 20348 ou `target_process_pids` vazio):**
     - Obtém o endpoint padrão via `IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender, eConsole)`.
     - Chama `IAudioClient::GetMixFormat()` e `Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, mix_format, None)`.
2. **Armadilha Clássica do WASAPI Loopback (Ausência de Clock em Silêncio):**
   - No Windows, quando nenhum aplicativo está reproduzindo áudio no endpoint de renderização, o WASAPI Loopback pode parar de sinalizar o `EventHandle` por segundos inteiros (ou entregar `AUDCLNT_BUFFERFLAGS_SILENT`). Se gravado diretamente sem preenchimento temporal, a trilha `SystemAudio` ficaria dessincronizada em relação ao `LocalMic`!
   - **Mitigação Obrigatória:** O worker WASAPI utiliza `WaitForMultipleObjects` com *timeout* curto (`20 ms`) ou um *silence generator stream* silencioso (`AUDCLNT_BUFFERFLAGS_SILENT`) ou avanço pelo relógio monotônico `QueryPerformanceCounter` para injetar frames de silêncio sincronizados (`0.0f32`) no SPSC sempre que `GetNextPacketSize() == 0` dentro da janela esperada de 20 ms, mantendo alinhamento exato A/V entre `LocalMic` e `SystemAudio`.
3. **Hot-Plug & Mudança de Dispositivo Padrão:**
   - Implementa `IMMNotificationClient` (`OnDefaultDeviceChanged`, `OnDeviceStateChanged`). Ao detectar mudança no dispositivo `eRender` (ou `eCapture` para o mic), sinaliza reconexão limpa do `IAudioClient` sem parar o gravador em disco.
4. **Microfone (`AudioChannelSource::LocalMic`):**
   - Stream WASAPI independente (`eCapture`, `eCommunications` com fallback `eConsole`) via `cpal` ou `IAudioClient` compartilhado + `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY`.

#### 3.2.2 Linux (`LinuxPipeWireBackend` + `LinuxPulseAudioBackend`)

No Linux, a prioridade é **PipeWire nativo** (padrão no Ubuntu 22.10+, Fedora, Arch, Pop!_OS), operando 100% em espaço de usuário sem root:

1. **PipeWire Nativo (`pipewire-rs`):**
   - Executa `pw::main_loop::MainLoop` em thread dedicada (`std::thread::Builder::new().name("kage-pw-audio")`).
   - **Captura Global do Sistema (`target_process_pids` vazio):** Cria `pw::stream::Stream` com propriedades:
     - `PW_KEY_MEDIA_TYPE = "Audio"`
     - `PW_KEY_MEDIA_CATEGORY = "Capture"`
     - `PW_KEY_MEDIA_ROLE = "Communication"`
     - `PW_KEY_NODE_NAME = "kage-koe-system-capture"`
     - **`PW_KEY_STREAM_CAPTURE_SINK = "true"`** — instrui o *session manager* (WirePlumber / PipeWire Media Session) a conectar o stream automaticamente às portas `.monitor` do sink padrão ativo e acompanhar trocas de sink (ex.: troca para fone Bluetooth) sem precisar gerenciar links manualmente!
   - **Captura Seletiva por PID (`target_process_pids` preenchido):** Registra listener no `pw::registry::Registry` monitorando objetos `PipeWire::Node` cuja propriedade `application.process.id` coincida com os PIDs desejados e `media.class == "Stream/Output/Audio"`. Para cada node correspondente, vincula as portas de saída (`output_FL`, `output_FR`) às portas de entrada do stream de captura usando `pw::core::Core::create_object::<pw::link::Link>` (com `object.linger = false` para limpeza automática no encerramento).
   - **Microfone (`AudioChannelSource::LocalMic`):** Segundo `pw::stream::Stream` com `PW_KEY_MEDIA_CATEGORY = "Capture"`, `PW_KEY_MEDIA_TYPE = "Audio"` sem `STREAM_CAPTURE_SINK` (conectado pelo WirePlumber à fonte de microfone padrão).
   - **Callback RT:** No evento `.process()` do stream, adquire o `pw::buffer::Buffer`, extrai slice `&[f32]` (`SPA_AUDIO_FORMAT_F32_LE`), escreve no SPSC `rtrb` e devolve o buffer imediatamente (`stream.queue_buffer`). Zero alocação, zero mutex.
2. **Detecção & Fallback Automático para PulseAudio (`libpulse-binding`):**
   - Na inicialização (`start()`), verifica presença do socket `$XDG_RUNTIME_DIR/pipewire-0` (ou `$PIPEWIRE_REMOTE`) e tenta conectar ao `pw::core::Core`.
   - Se o daemon for PulseAudio puro (ex.: distros LTS legadas ou ambientes X11 sem `pipewire-pulse`), aciona automaticamente o fallback `LinuxPulseAudioBackend`:
     - Usa `pulse::mainloop::threaded::Mainloop` + `Context`.
     - Consulta `Introspector::get_server_info` para obter `default_sink_name`.
     - Abre stream de gravação (`pa_stream_connect_record`) apontando para `format!("{default_sink_name}.monitor")` em `SampleSpec { format: Format::F32le, rate: 48_000, channels: 2 }`.
     - Assina `Context::subscribe(InterestMaskSet::SERVER | InterestMaskSet::SINK)` para detectar troca de `default_sink_name` e reconectar automaticamente o monitor.

---

### 3.3 Pipeline Assíncrono Dual-Consumer em Rust (Lock-Free, Anti-Crash, Resampling, VAD e Event Bus)

#### 3.3.1 Fluxo de Dados e Isolamento de Threads

```mermaid
flowchart LR
    subgraph RT ["Threads Real-Time do SO (Zero Alloc / Zero Mutex)"]
        MIC_CB["Callback Mic OS"]
        SYS_CB["Callback System Audio OS"]
    end

    subgraph LockFree ["Anéis Lock-Free SPSC (rtrb)"]
        RB_MIC["RingBuffer LocalMic (48kHz / nativo)"]
        RB_SYS["RingBuffer SystemAudio (48kHz / nativo)"]
    end

    subgraph Worker ["AudioIngestWorker (Thread Dedicada)"]
        DRAIN["Drena SPSC + Alinha Timestamp + Watchdog TCC"]
        FAN["Fan-out MPSC Bounded"]
    end

    subgraph ConsumerA ["Consumer A: Gravador Anti-Crash"]
        ENC["Mux Dual-Track L=Mic / R=System"]
        DISK["OpusOggWriter (.opus.part) ou ResilientWavWriter (.wav.part)"]
        FLUSH["Flush 1s + fsync 5s + Rename Atômico no Stop"]
    end

    subgraph ConsumerB ["Consumer B: Pré-processamento STT"]
        RES_M["RubatoResampler LocalMic -> 16kHz Mono"]
        RES_S["RubatoResampler SystemAudio -> 16kHz Mono"]
        VAD_M["SileroOnnxVad LocalMic (512 samples)"]
        VAD_S["SileroOnnxVad SystemAudio (512 samples)"]
        SEG["SpeechSegmenter (Pre-roll 300ms + Hangover 600ms)"]
    end

    OUT_STT["mpsc::Sender de VadSpeechChunk -> kage-core-stt"]
    OUT_BUS["EventBus (CoreEvent: SessionStarted, AudioSilenceWarning)"]

    MIC_CB --> RB_MIC --> DRAIN
    SYS_CB --> RB_SYS --> DRAIN
    DRAIN --> FAN
    DRAIN -- "Silencio >= 2000ms" --> OUT_BUS
    FAN -- "MPSC Disk (alta cap.)" --> ENC --> DISK --> FLUSH
    FAN -- "MPSC VAD (bounded)" --> RES_M --> VAD_M --> SEG
    FAN -- "MPSC VAD (bounded)" --> RES_S --> VAD_S --> SEG
    SEG --> OUT_STT
```

#### 3.3.2 Regras dos Consumers e Garantias Anti-Perda

1. **Orçamento de Memória dos Anéis SPSC (`rtrb`):**
   - Cada canal (`LocalMic`, `SystemAudio`) recebe um `rtrb::RingBuffer<f32>` pré-alocado no `start()`.
   - Capacidade padrão: `48_000 Hz * 2 ch * 8 s = 768_000` floats (`~3.0 MB` por canal, `~6.0 MB` no total para dual-track).
   - Se o consumidor `AudioIngestWorker` ficar para trás momentaneamente, o produtor RT **nunca bloqueia**: se `producer.slots() < needed`, registra incremento em `AtomicU64` (`dropped_samples`) e retorna imediatamente ao SO, mantendo o áudio do usuário livre de engasgos.
2. **Consumer A — Gravador Contínuo Anti-Crash em Disco (`DiskRecorderTask`):**
   - **Formato Padrão: Ogg/Opus Dual-Track (48 kHz Estéreo)** — como o codec Opus opera nativamente a 48.000 Hz (com suporte a sub-taxas via resampler leve caso o hardware opere em 44.1 kHz), Canal 0 (Esquerdo) armazena `LocalMic` e Canal 1 (Direito) armazena `SystemAudio` quando em `CaptureMode::MeetingDualTrack` (ou 1 canal mono em `CaptureMode::MicOnly`). Taxa típica de 32–48 kbps resulta em apenas ~14–22 MB por hora de reunião, preservando separação física perfeita de falantes!
   - **Formato Opcional Lossless: WAV PCM 16-bit ou Float32 (`ResilientWavWriter`):** útil para auditoria ou importação no Voice Studio.
   - **Protocolo Anti-Crash (Zero Perda em `SIGKILL` / Queda de Energia):**
     1. A gravação inicia em arquivo temporário explícito: `<session_dir>/audio.opus.part` (ou `audio.wav.part`).
     2. **Modo Ogg/Opus:** A cada bloco de 20 ms (960 amostras a 48 kHz), o encoder Opus gera um pacote e o empacota em páginas Ogg (`ogg::PacketWriter`) com `PacketWriteEndInfo::EndPage` a cada ~500 ms (25 pacotes = página Ogg autocontida com CRC32). Executa `BufWriter::flush()` a cada `1_000 ms` e `file.sync_data()` (`fsync`) a cada `5_000 ms`.
     3. **Modo WAV:** Grava cabeçalho RIFF/WAVE de 44 bytes no `start()`. A cada `1_000 ms` após `flush()`, faz `seek` temporário aos offsets `4` (`RIFF size`) e `40` (`data size`) atualizando os contadores `u32` little-endian e retornando ao fim do arquivo, seguido de `sync_data()` a cada `5_000 ms`.
     4. **Recovery no Startup (`kage-core-storage`):** Ao detectar `audio.opus.part` ou `audio.wav.part` órfãos de um encerramento abrupto, o sistema repara o tamanho RIFF (WAV) ou fecha a última página Ogg válida, renomeia atomicamente para `audio.opus` / `audio.wav` e agenda transcrição pendente (`pending_transcription`).
     5. **Encerramento Limpo:** No `stop()`, drena todos os samples remanescentes no SPSC até esvaziar, escreve página Ogg final (`EndStream`) ou tamanhos WAV exatos, chama `sync_all()` e executa rename atômico `audio.opus.part` -> `audio.opus`.
   - **Modo Efêmero (`persist_to_disk = false`):** Quando `kage-mod-dictation` aciona `CaptureMode::MicOnly`, o `DiskRecorderTask` é omitido (zero escrita em disco para ditados rápidos de alguns segundos), mantendo todo o restante do pipeline idêntico.
3. **Consumer B — Resampler 16 kHz Mono + Silero ONNX VAD (`VadSttPreprocessorTask`):**
   - **Resampling Determinístico (`rubato`):**
     - Mantém duas instâncias independentes de `RubatoResampler` (uma para `LocalMic`, uma para `SystemAudio`), **nunca** misturando os canais antes do VAD/STT.
     - Downmix estéreo -> mono (ou extração do canal primário quando o tap retorna duplicado) antes ou depois do resampler, usando `rubato::FftFixedInOut<f32>` (ou `SincFixedIn` quando a razão de entrada mudar dinamicamente, como 44.1 kHz -> 16 kHz ou Bluetooth 16 kHz -> 16 kHz bypass!). Quando `sample_rate_hz == 16_000 && channels == 1`, aplica **fast-path zero-resampling**.
   - **Silero ONNX VAD (`kage-core-vad` via `ort`):**
     - Silero VAD v5 processa janelas estritas de **512 amostras** a **16.000 Hz** (32 ms por frame), mantendo contexto de 64 amostras anteriores + tensor de estado oculto `state` (`[2, 1, 128]`) e tensor escalar `sr = 16000`.
     - Cada canal (`LocalMic` e `SystemAudio`) possui sua própria instância `SileroOnnxVad` para que o estado recorrente LSTM/GRU da fala do usuário não contamine o estado da fala remota.
     - O `SpeechSegmenter` envolve o `VoiceActivityDetector` com:
       - **Buffer Circular de Pré-Roll (300 ms ≈ 9–10 frames VAD):** preserva o ataque das palavras iniciais antes do threshold ser cruzado.
       - **Limiar de Probabilidade (`threshold = 0.50`, configurável)** + **`min_speech_ms = 250 ms`** (descarta cliques de teclado/tosse curtos).
       - **Hangover de Silêncio (`min_silence_ms = 600 ms`):** mantém segmento aberto em pausas naturais de respiração e só emite `VadSpeechChunk` ao encerrar a fala (ou ao atingir `max_segment_ms = 30_000 ms` para streaming contínuo em monólogos).
4. **Reuso entre Modos e Acoplamento no `kage-core-bus`:**
   - **Por que `VadSpeechChunk` NÃO trafega no `EventBus` (`tokio::broadcast`)?** O `EventBus` usa `tokio::sync::broadcast`, que exige `Clone` de cada evento para todos os assinantes (UI, logger, calendário, MCP). Enviar buffers PCM contínuos no broadcast geraria cópias de `Vec<f32>` desnecessárias e risco de `RecvError::Lagged` para consumidores lentos.
   - **Padrão Adotado:** O `EventBus` (`CoreEvent`) transporta exclusivamente eventos de controle, ciclo de vida, alertas de silêncio e segmentos transcritos (`SessionStarted`, `AudioSilenceWarning`, `TranscriptSegmentReady`, `SessionCompleted`, `ProviderFailover`). Já os pacotes de fala filtrados pelo VAD (`VadSpeechChunk`) trafegam por um canal tipado `tokio::sync::mpsc::Sender<VadSpeechChunk>` (ou port trait `SpeechChunkConsumer`) entregue diretamente ao `kage-core-stt`.

---

### 3.4 Stealth Máximo no Dock e em Compartilhamento de Tela (`app-stealth`)

Toda a lógica de stealth de janela vive exclusivamente em **`apps/desktop/src-tauri`** e **`native/macos-bridge/Sources/KageMacStealth/`**. O Core (`crates/core/*`) desconhece a existência de janelas, Dock ou bandeja.

```mermaid
stateDiagram-v2
    [*] --> HeadlessIdle: "Startup (LSUIElement + Accessory + visible=false)"
    HeadlessIdle --> HeadlessRecording: "Cmd+Shift+R / Auto-Start"
    HeadlessIdle --> PanelVisible: "Clique Menu Bar ou Atalho UI"
    PanelVisible --> HeadlessIdle: "Fechar / Esc / Cmd+Shift+H"

    HeadlessRecording --> PanelVisibleRecording: "Usuario abre HUD/Notas"
    PanelVisibleRecording --> HeadlessRecording: "Panic Hide (Cmd+Shift+H)"
    PanelVisibleRecording --> AutoHiddenShare: "ScreenShareWatcher detecta compartilhamento"
    AutoHiddenShare --> HeadlessRecording: "Gravacao continua 100% intacta no Core"
    HeadlessRecording --> HeadlessIdle: "Cmd+Shift+R (Stop) -> SessionCompleted"
```

#### 3.4.1 macOS — Proteção em 4 Camadas (`Info.plist` + `Tauri` + `KageMacStealth`)

1. **Camada 1 — Invisibilidade Absoluta no Dock e `Cmd+Tab`:**
   - `<key>LSUIElement</key><true/>` no `apps/desktop/src-tauri/Info.plist`: impede o `launchservicesd` de registrar ícone no Dock antes da inicialização do binário Rust.
   - `app.set_activation_policy(tauri::ActivationPolicy::Accessory);` em `apps/desktop/src-tauri/src/main.rs` (garante estado `NSApplication.ActivationPolicy.accessory` em tempo de execução, inclusive quando executado diretamente como binário portátil fora do `.app`).
2. **Camada 2 — `NSPanel` Não-Ativável + `sharingType = .none`:**
   - Em `tauri.conf.json`: `"visible": false`, `"skipTaskbar": true`, `"contentProtected": true`, `"macOSPrivateApi": false`.
   - `set_content_protected(true)` aplica publicamente `NSWindow.sharingType = .none` sem usar APIs privadas.
   - O helper `KageMacStealth` (`StealthWindow.swift`) estende a janela HUD para operar como **`NSPanel` não-ativável** (sem roubar foco do Zoom/Meet/IDE ao digitar notas rápidas ou consultar transcrição):
     - `styleMask`: inclui `.nonactivatingPanel` (quando janela HUD é criada como painel auxiliar flutuante; nota técnica importante: para evitar mutação insegura de classe ObjC `object_setClass` sobre `WryWindow` do Tauri, utilizar um `NSPanel` nativo ou crate compatível `tauri-nspanel` / `objc2-app-kit` para a janela `"hud"`, enquanto a janela `"main"` mantém `NSWindow` padrão com `applyStealth` + `visible: false`).
     - `panel.isFloatingPanel = true`, `panel.level = .floating`, `panel.hidesOnDeactivate = false`.
     - `panel.sharingType = .none`.
     - `panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .stationary]` — permanece acessível em Spaces em tela cheia (ex.: Zoom fullscreen), nunca entra no ciclo de janelas do `Cmd+~` (`ignoresCycle`) e permanece estático entre transições (`stationary`).
3. **Camada 3 — Proteção Definitiva Contra o Vazamento do `ScreenCaptureKit` (macOS 15+ Sequoia / macOS 26 Tahoe):**
   - **Realidade Técnica:** No macOS 15+ e 26, a Apple deprecou semanticamente o efeito de `NSWindow.sharingType = .none` sobre o compositor moderno; apps como Google Chrome (Google Meet), Zoom, Microsoft Teams e Discord usam `ScreenCaptureKit` (`SCStream`) em modo de captura de **Tela Inteira**, que lê o framebuffer composto e **ignora `sharingType = .none`**, expondo qualquer janela aberta!
   - **Contramedidas Obrigatórias em Profundidade:**
     1. **Operação 100% Headless por Padrão (`start_headless = true`):** durante reuniões, todas as janelas (`main` e `hud`) permanecem fechadas/ocultas (`orderOut(nil)`). O usuário controla tudo via atalhos globais (`CmdOrCtrl+Shift+R` gravar/parar, `CmdOrCtrl+Shift+M` marcador rápido) enquanto o `kage-core-audio` grava e transcreve em background.
     2. **Panic Hide Instantâneo (`panic_hide_hotkey = "CmdOrCtrl+Shift+H"`):** handler de atalho global com execução síncrona na main thread via `kage_stealth_panic_hide_all()` ocultando imediatamente todas as janelas, encerrando popovers da Menu Bar e deixando a captura no Core 100% intacta.
     3. **Auto-Hide Watcher (`auto_hide_on_screen_share = true`):** observador periódico leve (a cada `1.000 ms`, ativo **somente enquanto alguma janela do KageKoe estiver visível**, custo ~0% em modo headless) que detecta sessões de compartilhamento de tela **sem exigir permissão TCC de Gravação de Tela**:
        - Consulta `CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)` lendo apenas metadados públicos permitidos sem Screen Recording (`kCGWindowOwnerName`, `kCGWindowLayer`, `kCGWindowBounds`), combinando com inspeção de processos ativos (`screencaptureui`, `avconferenced` screen-sharing helpers, barras/overlays de compartilhamento do Zoom/Teams/Chrome) e presença de janela em camadas de sistema elevadas (`kCGScreenSaverWindowLevel` / sharing border overlays).
        - Ao detectar compartilhamento ativo, oculta automaticamente `main`/`hud` (`orderOut(nil)`), muda o ícone da Menu Bar para o modo camaleão e publica notificação silenciosa apenas interna em log (nunca exibe toast/banner na tela!).
     4. **Ícone Camaleão / Ocultável na Menu Bar (`NSStatusItem`):**
        - Fora de compartilhamento: ícone monocromático neutro (`isTemplate = true`).
        - Durante gravação com *Stealth Camaleão* ativo: **proibido** exibir ponto vermelho pulsante ou texto `"REC"` na Menu Bar (que denunciaria gravação ao compartilhar a tela inteira); opcionalmente oculta o próprio `NSStatusItem` (`statusItem.isVisible = false`) durante compartilhamento ativo, restaurando com `Cmd+Shift+H` ou fim do compartilhamento.

#### 3.4.2 Windows 10/11 (`app-stealth` Win32)

- **Exclusão de Captura (`WDA_EXCLUDEFROMCAPTURE`):**
  - Tauri `window.set_content_protected(true)` invoca `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` (`0x00000011`, suportado a partir do Windows 10 v2004 / Build 19041 com DWM ativo).
  - Eficácia prática de **~100%** contra Zoom, Microsoft Teams, Google Meet, Discord e OBS: a janela desaparece totalmente da captura (sem deixar caixa preta na tela compartilhada).
  - Chamada explícita de fallback/verificação no `.setup()` via `windows` crate (`GetWindowDisplayAffinity`) com log de diagnóstico caso o sistema esteja abaixo do Build 19041 (onde `WDA_MONITOR` deixaria caixa preta, devendo então acionar Auto-Hide).
- **Ocultação da Barra de Tarefas e `Alt+Tab`:**
  - `"skipTaskbar": true` no `tauri.conf.json` + aplicação explícita de estilo estendido Win32 no `HWND` (`GetWindowLongPtrW(hwnd, GWL_EXSTYLE)` -> adicionar `WS_EX_TOOLWINDOW` e remover `WS_EX_APPWINDOW` + `SetWindowPos(..., SWP_FRAMECHANGED)`), garantindo remoção total da barra de tarefas e do switcher `Alt+Tab` / `Win+Tab`.
- **Tray Icon Discreto + Panic Hide (`Ctrl+Shift+H`):** mantém ícone monocromático no Notification Area e suporta operação 100% *headless* análoga ao macOS.

#### 3.4.3 Linux — Wayland vs. X11 (`app-stealth`)

| Ambiente | Ocultação Taskbar / Alt+Tab | Exclusão em Compartilhamento de Tela | Estratégia Recomendada no `kage-koe` |
| :--- | :--- | :--- | :--- |
| **X11** | `skipTaskbar: true` aplica `_NET_WM_STATE_SKIP_TASKBAR` e `_NET_WM_STATE_SKIP_PAGER` via GTK/EWMH com alta confiabilidade. | **Inexistente.** A arquitetura do servidor X11 não isola clientes; qualquer `XGetImage`/`XShmGetImage` ou captura PipeWire/X11 lê todas as janelas mapeadas. | Operação **100% Headless** por padrão durante reuniões + **Panic Hide (`Super+Shift+H`)** instantâneo. |
| **Wayland (GNOME Mutter / KDE KWin / Hyprland / Sway)** | `skipTaskbar` não possui protocolo universal único (depende de janela auxiliar `xdg_toplevel` sem ícone ou *layer-shell* / app desktop configurado com `NoDisplay=true` quando rodado como daemon). | Isolamento entre clientes é garantido, porém o compartilhamento de tela via **`xdg-desktop-portal` (`PipeWire`)** ocorre dentro do compositor e **não há protocolo padrão universal** para "excluir janela própria" equivalente ao `WDA_EXCLUDEFROMCAPTURE`. Exceção notável: compositores como Hyprland oferecem regra explícita (`windowrulev2 = noscreenshare, class:^(kage-koe)$`). | Documentar regra opcional para compositores compatíveis (ex.: Hyprland `noscreenshare`), usar **Modo Headless por padrão**, tray via StatusNotifierItem (SNI / `libayatana-appindicator`) e atalho global via portal `org.freedesktop.portal.GlobalShortcuts` (ou X11 fallback). |

---

### 3.5 Especificação Concreta de Contratos, FFI, Crates, Manifestos e Testes

#### 3.5.1 Contratos Rust em `kage-core-bus` (`crates/core/kage-core-bus/src/lib.rs`)

Preserva todos os símbolos existentes (`SessionId`, `CaptureMode`, `AudioChannelSource`, `SessionMetadata`, `TranscriptSegment`, `CoreEvent`, `EventBus`) e adiciona **`CoreCommand`** e **`CommandBus`** de forma estritamente compatível:

```rust
use std::path::PathBuf;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

pub type SessionId = Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureMode {
    MeetingDualTrack,
    MicOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioChannelSource {
    LocalMic,
    SystemAudio,
    Mixed,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub title: Option<String>,
    pub calendar_event_id: Option<String>,
    pub attendees: Vec<String>,
    pub tags: Vec<String>,
    pub language_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub session_id: SessionId,
    pub start_ms: u64,
    pub end_ms: u64,
    pub channel: AudioChannelSource,
    pub speaker_id: Option<String>,
    pub text: String,
    pub is_final: bool,
    pub provider: String,
    pub confidence: Option<f32>,
}

/// Comandos imutáveis aceitos pelo Core a partir da UI, CLI headless, Hotkeys ou Módulos.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum CoreCommand {
    StartCapture {
        session_id: SessionId,
        mode: CaptureMode,
        persist_to_disk: bool,
        target_process_pids: Vec<u32>,
        metadata: SessionMetadata,
    },
    StopCapture {
        session_id: SessionId,
    },
    AddBookmark {
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
    },
    UpdateMetadata {
        session_id: SessionId,
        metadata: SessionMetadata,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEvent {
    SessionStarted {
        session_id: SessionId,
        mode: CaptureMode,
        started_at: DateTime<Utc>,
        metadata: SessionMetadata,
    },
    AudioSilenceWarning {
        session_id: SessionId,
        channel: AudioChannelSource,
        message: String,
    },
    TranscriptSegmentReady {
        segment: TranscriptSegment,
    },
    SessionCompleted {
        session_id: SessionId,
        completed_at: DateTime<Utc>,
        session_dir: PathBuf,
        audio_path: PathBuf,
        transcript_txt_path: PathBuf,
        transcript_json_path: PathBuf,
    },
    ProviderFailover {
        domain: String,
        from_provider: String,
        to_provider: String,
        reason: String,
    },
    /// Adição compatível: notificação de troca ou reconexão de dispositivo de áudio do SO.
    AudioDeviceSwitched {
        session_id: SessionId,
        channel: AudioChannelSource,
        device_name: String,
        new_sample_rate_hz: u32,
    },
}

#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<CoreEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx }
    }

    pub fn publish(&self, event: CoreEvent) -> usize {
        self.tx.send(event).unwrap_or(0)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.tx.subscribe()
    }
}

/// Canal tipado MPSC de entrada para envio de comandos ao orquestrador do Core.
#[derive(Clone)]
pub struct CommandBus {
    tx: mpsc::Sender<CoreCommand>,
}

impl CommandBus {
    pub fn channel(capacity: usize) -> (Self, mpsc::Receiver<CoreCommand>) {
        let (tx, rx) = mpsc::channel(capacity);
        (Self { tx }, rx)
    }

    pub async fn send(&self, cmd: CoreCommand) -> Result<(), mpsc::error::SendError<CoreCommand>> {
        self.tx.send(cmd).await
    }
}
```

#### 3.5.2 Contratos Rust em `kage-core-audio` e Estruturas Lock-Free (`crates/core/kage-core-audio/src/lib.rs`)

Preserva exatamente `AudioError`, `AudioFrame`, `CaptureConfig`, `AudioCaptureBackend` e `is_absolute_silence`, adicionando estruturas *lock-free*, pipeline *dual-consumer*, escritor anti-crash e resampler:

```rust
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use kage_core_bus::{AudioChannelSource, CaptureMode, EventBus, SessionId};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("permissão de captura de áudio negada ou silêncio TCC detectado: {0}")]
    PermissionOrSilence(String),
    #[error("dispositivo de áudio indisponível: {0}")]
    DeviceUnavailable(String),
    #[error("erro de I/O na persistência incremental de áudio: {0}")]
    Io(#[from] std::io::Error),
    #[error("falha no codec ou resampler de áudio: {0}")]
    Processing(String),
}

#[derive(Debug, Clone)]
pub struct AudioFrame {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub source: AudioChannelSource,
    pub timestamp_ms: u64,
    pub samples: Vec<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiskAudioFormat {
    OpusOgg,
    WavPcm16,
    WavFloat32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureConfig {
    pub mode: CaptureMode,
    pub sample_rate_hz: u32,
    pub silence_tcc_watchdog_ms: u64,
    pub target_process_pids: Vec<u32>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            mode: CaptureMode::MeetingDualTrack,
            sample_rate_hz: 16_000,
            silence_tcc_watchdog_ms: 2_000,
            target_process_pids: Vec::new(),
        }
    }
}

/// Extensão de configuração para o orquestrador de sessão dual-consumer do kage-core-audio.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineSessionConfig {
    pub session_id: SessionId,
    pub capture: CaptureConfig,
    /// false para ditado global efêmero (kage-mod-dictation); true para reuniões / Voice Studio.
    pub persist_to_disk: bool,
    pub disk_format: DiskAudioFormat,
    pub output_dir: PathBuf,
    pub ring_buffer_seconds: u32,
    pub disk_flush_interval_ms: u64,
    pub disk_fsync_interval_ms: u64,
    pub strict_tcc_fail: bool,
}

/// Métricas atômicas lock-free atualizadas pelo callback RT e pelo worker de ingestão.
#[derive(Debug, Default)]
pub struct LockFreeAudioMetrics {
    pub mic_frames_pushed: AtomicU64,
    pub mic_samples_dropped: AtomicU64,
    pub sys_frames_pushed: AtomicU64,
    pub sys_samples_dropped: AtomicU64,
    pub disk_bytes_written: AtomicU64,
    pub mic_sample_rate_hz: AtomicU64,
    pub sys_sample_rate_hz: AtomicU64,
    pub tcc_silence_warning_triggered: AtomicBool,
}

/// Lado produtor (thread Real-Time do SO): zero alocações e zero locks.
pub struct RtRingProducer {
    source: AudioChannelSource,
    producer: rtrb::Producer<f32>,
    sample_rate_hz: Arc<AtomicU64>,
    dropped_counter: Arc<AtomicU64>,
    pushed_counter: Arc<AtomicU64>,
}

impl RtRingProducer {
    /// Chamado exclusivamente no callback de áudio do SO. Nunca aloca ou bloqueia.
    #[inline]
    pub fn push_interleaved_f32(&mut self, samples: &[f32], current_sample_rate: u32) {
        self.sample_rate_hz
            .store(current_sample_rate as u64, Ordering::Relaxed);
        let available = self.producer.slots();
        if available < samples.len() {
            self.dropped_counter
                .fetch_add((samples.len() - available) as u64, Ordering::Relaxed);
        }
        let to_write = samples.len().min(available);
        if to_write > 0 {
            if let Ok(mut chunk) = self.producer.write_chunk_uninit(to_write) {
                chunk.fill_from_iter(samples[..to_write].iter().copied());
                chunk.commit_all();
                self.pushed_counter
                    .fetch_add(to_write as u64, Ordering::Relaxed);
            }
        }
    }
}

#[async_trait]
pub trait AudioCaptureBackend: Send + Sync {
    fn backend_name(&self) -> &'static str;
    async fn start(&mut self, config: CaptureConfig) -> Result<(), AudioError>;
    async fn stop(&mut self) -> Result<(), AudioError>;
}

/// Porta estendida para backends que escrevem diretamente no anel lock-free SPSC.
#[async_trait]
pub trait LockFreeCaptureBackend: AudioCaptureBackend {
    fn attach_ring_producers(
        &mut self,
        mic_producer: Option<RtRingProducer>,
        sys_producer: Option<RtRingProducer>,
        event_bus: EventBus,
        session_id: SessionId,
    );
}

/// Escritor incremental em disco com protocolo anti-crash (.part -> rename atômico).
pub trait DiskAudioWriter: Send {
    fn write_interleaved(&mut self, samples: &[f32], sample_rate_hz: u32, channels: u16)
        -> Result<usize, AudioError>;
    fn flush_checkpoint(&mut self, sync_to_disk: bool) -> Result<(), AudioError>;
    fn finalize(self: Box<Self>) -> Result<PathBuf, AudioError>;
}

/// Frame normalizado 16kHz mono entregue ao kage-core-vad após resampling.
#[derive(Debug, Clone)]
pub struct ResampledMonoChunk {
    pub session_id: SessionId,
    pub source: AudioChannelSource,
    pub timestamp_ms: u64,
    pub samples_16khz_mono: Vec<f32>,
}

/// Controlador do pipeline dual-consumer reutilizável por reuniões, ditado e CLI.
pub struct AudioPipelineHandle {
    pub session_id: SessionId,
    pub metrics: Arc<LockFreeAudioMetrics>,
    pub vad_rx: mpsc::Receiver<ResampledMonoChunk>,
    pub final_audio_path: Option<PathBuf>,
}

/// Detector de silêncio absoluto (bloqueio silencioso TCC) executado fora do callback RT.
pub struct TccSilenceWatchdog {
    limit_ms: u64,
    consecutive_zero_ms: u64,
    ever_saw_nonzero: bool,
    warning_emitted: bool,
}

impl TccSilenceWatchdog {
    pub fn new(limit_ms: u64) -> Self {
        Self {
            limit_ms,
            consecutive_zero_ms: 0,
            ever_saw_nonzero: false,
            warning_emitted: false,
        }
    }

    /// Retorna `true` uma única vez quando o canal entrega silêncio absoluto desde o início por >= `limit_ms`.
    pub fn observe(&mut self, samples: &[f32], frame_duration_ms: u64) -> bool {
        if self.ever_saw_nonzero || self.warning_emitted {
            return false;
        }
        if is_absolute_silence(samples) {
            self.consecutive_zero_ms += frame_duration_ms;
            if self.consecutive_zero_ms >= self.limit_ms {
                self.warning_emitted = true;
                return true;
            }
        } else if !samples.is_empty() {
            self.ever_saw_nonzero = true;
            self.consecutive_zero_ms = 0;
        }
        false
    }
}

pub fn is_absolute_silence(samples: &[f32]) -> bool {
    !samples.is_empty() && samples.iter().all(|s| *s == 0.0)
}

/// Repara arquivos `.opus.part` ou `.wav.part` deixados após crash antes de indexar
/// (implementação em `kage_core_audio::recovery`).
pub trait CrashRecovery {
    fn recover_partial_recording(&self, part_path: &Path) -> Result<PathBuf, AudioError>;
}
```

#### 3.5.3 Contratos Rust em `kage-core-vad` (`crates/core/kage-core-vad/src/lib.rs`)

Preserva exatamente `VadError`, `VadDecision` e `VoiceActivityDetector`, adicionando a configuração do Silero ONNX v5, o segmento pronto para STT (`VadSpeechChunk`) e o wrapper de hangover/pré-roll (`SpeechSegmenter`):

```rust
use kage_core_bus::{AudioChannelSource, SessionId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VadError {
    #[error("modelo VAD não carregado: {0}")]
    ModelNotLoaded(String),
    #[error("taxa de amostragem não suportada: {0} Hz")]
    UnsupportedSampleRate(u32),
    #[error("tamanho de janela inválido: esperado {expected}, recebido {actual}")]
    InvalidFrameLength { expected: usize, actual: usize },
    #[error("falha de inferência ONNX: {0}")]
    Inference(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadDecision {
    pub is_speech: bool,
    pub probability: f32,
}

pub trait VoiceActivityDetector: Send {
    fn process_frame(&mut self, pcm_16khz_mono: &[f32]) -> Result<VadDecision, VadError>;
    fn reset(&mut self);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SileroVadConfig {
    pub sample_rate_hz: u32,      // 16_000
    pub window_samples: usize,    // 512 (32ms @ 16kHz no Silero v5)
    pub speech_threshold: f32,    // 0.50
    pub pre_roll_ms: u32,         // 300 ms
    pub min_speech_ms: u32,       // 250 ms
    pub min_silence_ms: u32,      // 600 ms
    pub max_segment_ms: u32,      // 30_000 ms
}

impl Default for SileroVadConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: 16_000,
            window_samples: 512,
            speech_threshold: 0.50,
            pre_roll_ms: 300,
            min_speech_ms: 250,
            min_silence_ms: 600,
            max_segment_ms: 30_000,
        }
    }
}

/// Bloco de fala contínuo já filtrado por VAD (zero silêncio/ruído) pronto para kage-core-stt.
#[derive(Debug, Clone)]
pub struct VadSpeechChunk {
    pub session_id: SessionId,
    pub channel: AudioChannelSource,
    pub start_ms: u64,
    pub end_ms: u64,
    pub sample_rate_hz: u32,
    pub samples_16khz_mono: Vec<f32>,
    pub max_speech_probability: f32,
}

/// Máquina de estados de hangover e pré-roll desacoplada da implementação concreta de VAD.
pub trait SpeechSegmenter: Send {
    /// Consome um frame exato de `SileroVadConfig.window_samples` (512 @ 16 kHz)
    /// e retorna `Some(VadSpeechChunk)` quando o hangover de silêncio ou `max_segment_ms` fecha o segmento.
    fn push_window(&mut self, pcm_16khz_mono: &[f32], timestamp_ms: u64) -> Result<Option<VadSpeechChunk>, VadError>;
    /// Força flush de qualquer fala acumulada ao encerrar a sessão e reinicia estado do VAD.
    fn flush(&mut self) -> Option<VadSpeechChunk>;
}
```

#### 3.5.4 Assinaturas C-ABI FFI Concretas (`native/macos-bridge` ↔ Rust)

##### A. Ponte `KageMacAudio` (`KageMacAudio.h` / Swift `@_cdecl` ↔ `kage-core-audio`)

```c
// KageMacAudio.h — Zero dependências de AppKit ou EventKit
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum KageAudioStatus {
    KAGE_AUDIO_OK = 0,
    KAGE_AUDIO_ERR_UNSUPPORTED_OS = -1,
    KAGE_AUDIO_ERR_INVALID_ARG = -2,
    KAGE_AUDIO_ERR_TAP_CREATE_FAILED = -3,
    KAGE_AUDIO_ERR_AGGREGATE_FAILED = -4,
    KAGE_AUDIO_ERR_IOPROC_FAILED = -5,
    KAGE_AUDIO_ERR_TCC_DENIED = -6,
    KAGE_AUDIO_ERR_INTERNAL = -99
} KageAudioStatus;

typedef enum KageMacChannel {
    KAGE_CHANNEL_LOCAL_MIC = 0,
    KAGE_CHANNEL_SYSTEM_AUDIO = 1
} KageMacChannel;

typedef enum KageMacAudioEventKind {
    KAGE_EVENT_DEVICE_SWITCHED = 1,
    KAGE_EVENT_DEVICE_DISCONNECTED = 2,
    KAGE_EVENT_TARGET_PID_EXITED = 3,
    KAGE_EVENT_SAMPLE_RATE_CHANGED = 4
} KageMacAudioEventKind;

typedef struct KageTapStartConfig {
    bool capture_system_audio;
    bool capture_microphone;
    bool exclude_self_pid;
    const uint32_t* target_pids;
    size_t target_pids_len;
    uint32_t preferred_sample_rate_hz; // 0 = usar nativo do dispositivo
} KageTapStartConfig;

// Executado no thread RT do Core Audio: proibido bloquear, alocar ou reter objetos Swift.
typedef void (*KageAudioPcmCallback)(
    void* user_data,
    uint32_t channel,
    uint32_t sample_rate_hz,
    uint16_t num_channels,
    uint32_t num_frames,
    const float* interleaved_f32,
    uint64_t host_time_ns
);

// Executado na fila serial de controle (fora do thread RT).
typedef void (*KageAudioEventCallback)(
    void* user_data,
    uint32_t event_kind,
    uint32_t channel,
    uint32_t value_u32,
    const char* detail_utf8
);

bool kage_audio_is_process_tap_supported(void);
int32_t kage_audio_check_mic_tcc_status(void); // 0=notDetermined, 1=restricted, 2=denied, 3=authorized
int32_t kage_audio_tap_create(
    const KageTapStartConfig* config,
    KageAudioPcmCallback pcm_cb,
    KageAudioEventCallback event_cb,
    void* user_data,
    void** out_handle
);
int32_t kage_audio_tap_start(void* handle);
int32_t kage_audio_tap_stop(void* handle);
void kage_audio_tap_destroy(void* handle);

#ifdef __cplusplus
}
#endif
```

Binding correspondente no lado Rust (`crates/core/kage-core-audio/src/platform/macos_ffi.rs`, sob `#[cfg(target_os = "macos")]`):

```rust
#[repr(C)]
pub struct KageTapStartConfig {
    pub capture_system_audio: bool,
    pub capture_microphone: bool,
    pub exclude_self_pid: bool,
    pub target_pids: *const u32,
    pub target_pids_len: usize,
    pub preferred_sample_rate_hz: u32,
}

pub type KageAudioPcmCallback = unsafe extern "C" fn(
    user_data: *mut std::ffi::c_void,
    channel: u32,
    sample_rate_hz: u32,
    num_channels: u16,
    num_frames: u32,
    interleaved_f32: *const f32,
    host_time_ns: u64,
);

pub type KageAudioEventCallback = unsafe extern "C" fn(
    user_data: *mut std::ffi::c_void,
    event_kind: u32,
    channel: u32,
    value_u32: u32,
    detail_utf8: *const std::os::raw::c_char,
);

extern "C" {
    pub fn kage_audio_is_process_tap_supported() -> bool;
    pub fn kage_audio_check_mic_tcc_status() -> i32;
    pub fn kage_audio_tap_create(
        config: *const KageTapStartConfig,
        pcm_cb: KageAudioPcmCallback,
        event_cb: KageAudioEventCallback,
        user_data: *mut std::ffi::c_void,
        out_handle: *mut *mut std::ffi::c_void,
    ) -> i32;
    pub fn kage_audio_tap_start(handle: *mut std::ffi::c_void) -> i32;
    pub fn kage_audio_tap_stop(handle: *mut std::ffi::c_void) -> i32;
    pub fn kage_audio_tap_destroy(handle: *mut std::ffi::c_void);
}
```

##### B. Ponte `KageMacStealth` (`KageMacStealth.h` ↔ `apps/desktop/src-tauri` — Exclusiva do Anel Externo)

```c
// KageMacStealth.h — Linkado exclusivamente por apps/desktop/src-tauri
#pragma once
#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Aplica sharingType = .none e collectionBehavior auxiliar na NSWindow/NSPanel fornecida pelo Tauri.
int32_t kage_stealth_apply_window_protection(void* ns_window_ptr, bool floating_hud);

// Oculta todas as janelas imediatamente via AppKit Main Thread (orderOut(nil)).
int32_t kage_stealth_panic_hide_all(void);

// Verifica heuristicamente se sessão de compartilhamento de tela parece ativa (sem permissão Screen Recording).
bool kage_stealth_is_screen_share_likely_active(void);

#ifdef __cplusplus
}
#endif
```

##### C. Divisão Alvo de `native/macos-bridge/Package.swift` (Isolamento Core vs. AppKit)

```swift
// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "KageMacBridge",
    platforms: [.macOS(.v14)],
    products: [
        // Linkado por kage-core-audio: ZERO AppKit, ZERO EventKit.
        .library(name: "KageMacAudio", type: .static, targets: ["KageMacAudio"]),
        // Linkado exclusivamente por apps/desktop/src-tauri (app-stealth).
        .library(name: "KageMacStealth", type: .static, targets: ["KageMacStealth"]),
    ],
    targets: [
        .target(
            name: "KageMacAudio",
            path: "Sources/KageMacAudio",
            linkerSettings: [
                .linkedFramework("CoreAudio"),
                .linkedFramework("AudioToolbox"),
                .linkedFramework("AVFoundation"),
                .linkedFramework("Foundation"),
            ]
        ),
        .target(
            name: "KageMacStealth",
            path: "Sources/KageMacStealth",
            linkerSettings: [
                .linkedFramework("AppKit"),
                .linkedFramework("CoreGraphics"),
                .linkedFramework("Foundation"),
            ]
        ),
    ]
)
```

#### 3.5.5 Crates Recomendadas e Feature Flags

| Crate | Destino no Workspace | Versão / Features Recomendadas | Propósito Técnico |
| :--- | :--- | :--- | :--- |
| `rtrb` | `kage-core-audio` | `0.3` (default) | Ring buffer SPSC *lock-free*, *wait-free* no caminho feliz, `write_chunk_uninit` para zero alocação no callback RT. |
| `rubato` | `kage-core-audio` | `0.16` (default) | Resampler FFT/Sinc em Rust puro de alta precisão para normalização em 16 kHz mono sem alocações no loop. |
| `cpal` | `kage-core-audio` | `0.15` (`default`) | Captura de microfone multiplataforma (fallback/complemento WASAPI/ALSA/CoreAudio) e enumeração de endpoints. |
| `ogg` + `audiopus` | `kage-core-audio` | `ogg = "0.9"`, `audiopus = "0.3"` (feature `opus-recording`, default) | Codificação Opus 48 kHz dual-track em páginas Ogg resilientes a *crash*. *(Alternativa se build MSVC de `libopus` falhar: feature `wav-only` com `hound = "3.5"` + worker Opus).* |
| `hound` | `kage-core-audio` | `3.5` | Escrita/reparo de WAV PCM16 / Float32 lossless. |
| `windows` | `kage-core-audio` (`cfg(windows)`) | `0.58` (`Win32_Media_Audio`, `Win32_System_Com`, `Win32_System_Com_StructuredStorage`, `Win32_Foundation`, `Win32_System_Threading`, `Win32_System_SystemInformation`) | WASAPI Loopback, `ActivateAudioInterfaceAsync` (Process Loopback por PID), `IMMNotificationClient`. |
| `pipewire` | `kage-core-audio` (`cfg(target_os="linux")`) | `0.8` | Stream PipeWire nativo (`PW_KEY_STREAM_CAPTURE_SINK`) e links por PID sem root. |
| `libpulse-binding` | `kage-core-audio` (`cfg(target_os="linux")`, feature `pulseaudio-fallback`) | `2.28` | Fallback para `.monitor` em sistemas Linux baseados em PulseAudio legado. |
| `ort` + `ndarray` | `kage-core-vad` | `ort = { version = "2.0.0-rc", features = ["ndarray", "load-dynamic"] }` | Execução do Silero ONNX VAD v5 com estado recorrente persistente por canal. |
| `tauri` + `tauri-plugin-global-shortcut` | `apps/desktop/src-tauri` | `tauri = { version = "2", features = ["tray-icon"] }`, `tauri-plugin-global-shortcut = "2"` | Shell `app-stealth`, tray camaleão, hotkeys globais (`Cmd+Shift+R`, `Cmd+Shift+H`). |
| `windows` | `apps/desktop/src-tauri` (`cfg(windows)`) | `0.58` (`Win32_UI_WindowsAndMessaging`, `Win32_Foundation`) | Verificação `WDA_EXCLUDEFROMCAPTURE` e `WS_EX_TOOLWINDOW` (ocultar do `Alt+Tab`). |

*(Nota de Build macOS: o `build.rs` de `kage-core-audio` invoca `swift build -c release --product KageMacAudio` em `native/macos-bridge` e emite `cargo:rustc-link-lib=static=KageMacAudio` + `-framework CoreAudio -framework AudioToolbox -framework AVFoundation -framework Foundation`. O `build.rs` de `apps/desktop/src-tauri` invoca `--product KageMacStealth` e linka `-framework AppKit -framework CoreGraphics`.)*

#### 3.5.6 Manifestos Completos (`Info.plist`, `entitlements.plist`, `tauri.conf.json` e `capabilities/default.json`)

**1. `apps/desktop/src-tauri/Info.plist` (Completo):**

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDisplayName</key>
  <string>KageKoe</string>
  <key>CFBundleIdentifier</key>
  <string>dev.miyake.kagekoe</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.2</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>KageKoe precisa do microfone para capturar sua voz localmente durante reuniões e ditado.</string>
  <key>NSAudioCaptureUsageDescription</key>
  <string>KageKoe precisa capturar o áudio do sistema localmente via Core Audio Process Tap para transcrever reuniões sem bots.</string>
  <key>NSSpeechRecognitionUsageDescription</key>
  <string>KageKoe usa o Apple Speech on-device para transcrição local de baixa latência.</string>
  <key>NSCalendarsFullAccessUsageDescription</key>
  <string>KageKoe lê eventos do calendário local para preencher título, participantes e automatizar gravações.</string>
</dict>
</plist>
```

**2. `apps/desktop/src-tauri/entitlements.plist` (Hardened Runtime Local Dev `KageKoe Local Dev`):**

> [!IMPORTANT]
> **Ausência Proposital de Sandbox e Screen Recording:** Não habilite `com.apple.security.app-sandbox` nem solicite permissão de *Screen Recording*: o App Sandbox restringiria acesso direto ao `AudioHardwareCreateProcessTap` sem *temporary-exception*, impediria modo portátil arbitrário (`KAGE_KOE_DATA_DIR`) e bloquearia sidecars locais. O Hardened Runtime ativado via `--options runtime` no `codesign` mantém as proteções de memória com os *entitlements* mínimos abaixo. *(Quando modelos locais ONNX/Whisper ou `ort` carregarem bibliotecas dinâmicas assinadas fora do bundle em modo portátil/dev, avaliar `com.apple.security.cs.disable-library-validation` apenas se necessário — detalhado na RFC 06).*

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>com.apple.security.device.audio-input</key>
  <true/>
  <key>com.apple.security.network.client</key>
  <true/>
  <key>com.apple.security.personal-information.calendars</key>
  <true/>
</dict>
</plist>
```

**3. `apps/desktop/src-tauri/tauri.conf.json` (Alinhado ao Bundle `KageKoe.app` / `dev.miyake.kagekoe`):**

```json
{
  "$schema": "https://schema.tauri.app/config/2",
  "productName": "KageKoe",
  "version": "0.1.0",
  "identifier": "dev.miyake.kagekoe",
  "build": {
    "frontendDist": "../ui/dist"
  },
  "app": {
    "macOSPrivateApi": false,
    "windows": [
      {
        "label": "main",
        "title": "KageKoe",
        "width": 1120,
        "height": 760,
        "visible": false,
        "skipTaskbar": true,
        "contentProtected": true
      },
      {
        "label": "hud",
        "title": "KageKoe HUD",
        "width": 420,
        "height": 180,
        "visible": false,
        "decorations": false,
        "transparent": true,
        "alwaysOnTop": true,
        "skipTaskbar": true,
        "contentProtected": true
      }
    ],
    "security": {
      "csp": "default-src 'self'; img-src 'self' asset: https://asset.localhost; style-src 'self' 'unsafe-inline'"
    }
  },
  "bundle": {
    "active": true,
    "targets": "all",
    "macOS": {
      "signingIdentity": "KageKoe Local Dev",
      "entitlements": "./entitlements.plist",
      "minimumSystemVersion": "14.2"
    }
  }
}
```

**4. `apps/desktop/src-tauri/capabilities/default.json` (Capabilities Tauri v2):**

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "default",
  "description": "Capabilities mínimas das janelas Stealth (main e hud) com Content Protection e hotkeys globais.",
  "windows": ["main", "hud"],
  "permissions": [
    "core:default",
    "core:window:allow-hide",
    "core:window:allow-show",
    "core:window:allow-set-focus",
    "core:window:allow-set-always-on-top",
    "core:window:allow-set-skip-taskbar",
    "core:window:allow-set-content-protected",
    "global-shortcut:allow-register",
    "global-shortcut:allow-unregister",
    "global-shortcut:allow-is-registered"
  ]
}
```

#### 3.5.7 Checklist Objetivo de Testes

##### A. Testes Automatizados de Core Isolado (CI / Sem UI / Sem Hardware)
- [ ] **Fronteira Hexagonal:** `cargo test -p 'kage-core-*'` executa e passa sem compilar `apps/desktop`, Tauri, `AppKit` ou qualquer crate em `crates/modules/*`.
- [ ] **SPSC Lock-Free (`rtrb`):** `RtRingProducer` enchendo além da capacidade não entra em deadlock nem aloca; `mic_samples_dropped` incrementa exatamente igual ao excesso descartado.
- [ ] **Watchdog TCC (`is_absolute_silence`):** Injetar 2.000 ms de `0.0f32` em `SystemAudio` via `MockAudioBackend` dispara exatamente 1 `CoreEvent::AudioSilenceWarning` sem interromper gravação; injetar `0.001` antes de 2s suprime o aviso.
- [ ] **Resiliência Anti-Crash em Disco:** Gravar 10s em `OpusOgg` e `WavPcm16` em `.part`, abortar antes de `finalize()`, invocar `CrashRecovery::recover_partial_recording()` e validar que o arquivo resultante é legível e preserva duração >= 9s (dentro da janela do último `flush`).
- [ ] **Resampler + Silero ONNX VAD (`kage-core-vad`):**
  - Alimentar 48 kHz estéreo e 44.1 kHz mono -> confirmar saída exata em 16.000 Hz mono com variação de comprimento <= 1 frame.
  - Alimentar ruído branco baixo / silêncio -> zero `VadSpeechChunk` emitidos.
  - Alimentar amostra de fala real (`tests/fixtures/speech_pt_br_16k.wav`) -> emissão com pré-roll >= 200 ms intacto e reset completo entre sessões (`VadError::InvalidFrameLength` validado para buffers diferentes de 512 amostras).
- [ ] **Reuso por `CaptureMode`:** `CaptureMode::MicOnly` + `persist_to_disk = false` não cria pasta/arquivo em disco e entrega `VadSpeechChunk` exclusivamente com `AudioChannelSource::LocalMic`.

##### B. Testes de Integração por Sistema Operacional (Hardware / OS Target)
- [ ] **macOS 14.2+ (`KageMacAudio`):**
  - Reproduzir áudio via `afplay` (processo conhecido) e validar captura limpa em `SystemAudio` com `target_process_pids = [pid]` e em modo global excluindo o próprio PID (sem eco quando o próprio processo reproduz som).
  - Validar ausência de pílula roxa/azul de gravação de tela na barra de menu durante Process Tap.
  - Simular troca de saída padrão (`SwitchAudioSource` ou plug/unplug de fone P2/USB) durante gravação contínua e verificar reconexão automática < 250 ms + emissão de `CoreEvent::AudioDeviceSwitched`.
  - Simular negação TCC em System Settings -> confirmar emissão de `CoreEvent::AudioSilenceWarning` em <= 2,2 s.
  - Recompilar `KageKoe.app` e assinar via `scripts/install-macos.sh` com `KageKoe Local Dev` -> confirmar que TCC de Microfone e System Audio permanecem concedidos sem novo prompt.
- [ ] **Windows 10/11:**
  - Validar WASAPI Process Loopback por PID em Windows 11 / Win10 Build >= 20348 capturando Chrome/Edge sem capturar som de `powershell`/player paralelo.
  - Validar preenchimento temporal de silêncio quando endpoint de renderização fica ocioso (desvio temporal `LocalMic` vs `SystemAudio` < 20 ms após 5 minutos).
- [ ] **Linux:**
  - Validar `PW_KEY_STREAM_CAPTURE_SINK` no PipeWire (Fedora/Ubuntu moderno) sem root.
  - Validar fallback automático para PulseAudio `.monitor` quando daemon PipeWire está ausente.

##### C. Testes de Stealth (`app-stealth`)
- [ ] **macOS:** Confirmar `LSUIElement` = `1` (`defaults read .../Info.plist LSUIElement`), ausência do ícone no Dock, ausência no `Cmd+Tab` e `NSWindow.sharingType == .none`.
- [ ] **macOS 15+/26 (`ScreenCaptureKit` Verification):** Compartilhar tela inteira via Google Meet/Zoom/OBS com `start_headless = true` -> confirmar invisibilidade total; abrir HUD, pressionar `Cmd+Shift+H` -> confirmar ocultação em < 16 ms sem queda na gravação em disco.
- [ ] **Windows:** Confirmar `GetWindowDisplayAffinity(hwnd) == WDA_EXCLUDEFROMCAPTURE`, ausência na barra de tarefas e no `Alt+Tab`, e invisibilidade em gravação OBS/Teams.
- [ ] **Linux:** Confirmar `_NET_WM_STATE_SKIP_TASKBAR` no X11 e operação headless segura no Wayland/X11.

---

## 4. Riscos, Limitações Explícitas e Gatilhos de Revisão

| Risco / Limitação | Probabilidade × Impacto | Mitigação Implementada | Gatilho de Revisão (Revisit Trigger) |
| :--- | :--- | :--- | :--- |
| **Vazamento visual em `ScreenCaptureKit` (macOS 15+/26)** | **Alta × Crítico** (em compartilhamento de tela inteira com janela aberta) | Modo 100% *headless* por padrão (`start_headless = true`), Panic Hide global (`Cmd+Shift+H`), Auto-Hide watcher e ícone camaleão. | Se a Apple introduzir flag oficial suportada pelo `ScreenCaptureKit` para exclusão de janela própria sem *entitlements* privados no macOS 26.x/27. |
| **Falso positivo no Watchdog TCC quando ninguém fala na sala** | **Média × Médio** | Watchdog emite `CoreEvent::AudioSilenceWarning` **não-fatal** (não interrompe gravação em disco) e só alerta se zero absoluto persistir desde o início (`!ever_saw_nonzero`). | Se a Apple disponibilizar API pública de consulta prévia de status TCC para `NSAudioCaptureUsageDescription` equivalente ao `AVCaptureDevice.authorizationStatus`. |
| **Degradação Bluetooth A2DP -> HFP/SCO 16 kHz** | **Média × Médio** | Streams independentes de Mic e System Tap preservam A2DP 48 kHz quando o usuário usa microfone do MacBook/USB; listener adapta `RubatoResampler` se usuário escolher mic Bluetooth. | Adoção generalizada no macOS/Windows de Bluetooth LE Audio (LC3 wideband duplex). |
| **Complexidade de build estático `audiopus_sys` (CMake) no Windows** | **Média × Baixo/Médio** | Feature flag isolando `OpusOgg` vs `WavPcm16` (`hound` pure Rust); documentar pré-requisito `cmake` ou fallback WAV + transcodificação offline. | Se o build CI do Windows MSVC falhar recorrentemente com `audiopus`, trocar para encoder Opus via crate pure-Rust madura ou pipe `ffmpeg` opcional no pós-processamento. |
| **Limites do `ScreenShareWatcher` sem permissão Screen Recording** | **Média × Médio** | Detecção limitada a processos conhecidos e metadados públicos de `CGWindowListCopyWindowInfo` (sem ler `kCGWindowName` bloqueado); nunca depende de permissão invasiva, mantendo `Cmd+Shift+H` como garantia determinística. | Atualizações do macOS que restrinjam `kCGWindowOwnerName` sem Screen Recording exigirão depender apenas de detecção por processos/estado de rede + Panic Hide manual. |
| **Ausência de exclusão por janela no X11 e fragmentação Wayland** | **Alta × Médio** (em Linux) | Documentação transparente da limitação do X11/Wayland; operação *headless* padrão + regra recomendada para compositores compatíveis (ex.: Hyprland `noscreenshare`). | Adoção de protocolo padrão oficial no `xdg-desktop-portal` para exclusão de janelas em screencasts Wayland. |

---

## 5. Registro de Revisão e Próximos Passos

### 5.1 Feedback de Revisão vs. Resposta do Autor

| Papel | Comentário / Ponto Levantado | Resposta do Autor / Status |
| :--- | :--- | :--- |
| **Revisão Arquitetural (Pendente)** | Aguardando auditoria de acoplamento com RFCs 02–06 na consolidação (RFC 07). | RFC publicada em `Status: Draft`; fronteira `KageMacAudio` vs `KageMacStealth` já isolada desde a criação. |

### 5.2 Critérios de Aceitação desta RFC

1. Validação pelo mantenedor do repositório (`miyake-san`) após consolidação com a RFC 02 (`kage-core-stt`) e RFC 06 (`build/codesign`).
2. Atualização eventual do status para `Accepted` apenas após confirmação explícita do proprietário e eventual atualização/emenda em `ADR-0002` se alguma alteração de contrato C-ABI for solicitada.
