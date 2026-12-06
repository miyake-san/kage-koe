# RFC 02 — Transcrição Híbrida (Apple Speech + Open Source + APIs), Diarização e Model Router

> [!IMPORTANT]
> **Precedência (2026-12-06):** em qualquer divergência, prevalecem a [RFC 07 — Master Blueprint](07-master-blueprint.md) (decisões §1.2, §6.1, §6.1.2 e desvios §6.1.1) e os ADRs [0004](../adrs/0004-cli-split-and-swiftpm-partitioning.md)–[0008](../adrs/0008-hybrid-calendar-integration.md). Os achados desta RFC e a errata pendente estão em [`validation-and-improvements.md`](validation-and-improvements.md). O `CircuitBreaker` implementado em `kage-core-router` já corrige o P0 de `HalfOpen` (sonda única RAII, `Retry-After`, cooldowns de credencial/cota).

- **Status:** Draft
- **Data:** 2026-12-04
- **Crates / Componentes:** `kage-core-stt`, `kage-core-diarization`, `kage-core-router`, `kage-core-vad`, `kage-core-bus`, `kage-core-storage`, `native/macos-bridge` (`KageMacSpeech`), `kage-worker-stt` (e consumidores externos `kage-mod-summarizer`, `kage-mod-voice-studio`, `kage-mod-dictation`)
- **ADRs Relacionados:** [ADR-0001](../adrs/0001-rust-tauri-hexagonal-core.md), [ADR-0002](../adrs/0002-macos-core-audio-tap-and-stealth.md), [ADR-0003](../adrs/0003-self-signed-local-codesign-tcc.md)
- **Documento Mestre:** [`00-master-architecture-report.md`](../architecture/00-master-architecture-report.md)
- **Especificação de Origem:** [`02-stt-diarization-router.prompt.md`](02-stt-diarization-router.prompt.md)
- **Diagrama Editável (Opcional):** A ser consolidado no passo de revisão arquitetural pós-RFC 07 (diagramas normativos Mermaid embutidos nas seções 1, 3, 4 e 6).

---

## 1. Contexto, Decisão Proposta e Drivers Arquiteturais

### 1.1 Problema e Decisão a Tomar
O núcleo do `kage-koe` precisa transformar áudio bruto capturado em modo dual-track (`LocalMic` + `SystemAudio`) ou `MicOnly` em transcrições precisas, diarizadas e resilientes a falhas de rede, limites de API e restrições de memória — operando primariamente em **macOS (Apple Silicon)** com portabilidade garantida para **Windows** e **Linux**.

Esta RFC especifica a arquitetura técnica de produção para três pilares do Anel Interno (`crates/core/*`):
1. **`kage-core-stt`:** pipeline híbrido combinando Apple Speech nativo (`SpeechAnalyzer`/`SpeechTranscriber` no macOS 26+ e `SFSpeechRecognizer` no macOS 14–15), motores open source locais (`whisper.cpp` via `whisper-rs` e NVIDIA Parakeet via `sherpa-rs`/`ort`) em processos *worker* isolados, e adaptadores BYOK cloud com verificação prévia de idiomas e *hotwords*.
2. **`kage-core-diarization`:** diarização híbrida em 3 camadas (separação física de canal + embeddings acústicos ONNX + memória persistente de *voiceprints* entre reuniões com cruzamento de participantes) em design *clean-room* inspirado no Biscotti.
3. **`kage-core-router`:** roteador unificado reutilizável por STT (`kage-core-stt`), LLM (`kage-mod-summarizer`) e TTS (`kage-mod-voice-studio`), equipado com motor de políticas de privacidade/idioma/latência, *Circuit Breaker* com proteção contra *thundering herd*, taxonomia determinística de erros HTTP/locais e fila durável garantida por SQLite em `kage-core-storage`.

### 1.2 Drivers de Decisão e Restrições Invioláveis
- **Regra Anti-Perda de Áudio:** O áudio bruto deve ser persistido incrementalmente em disco pelo pipeline de captura (`kage-core-audio` + `kage-core-storage`) **antes** de qualquer chamada a STT ou provedor externo. Falhas em STT ou rede jamais invalidam a gravação.
- **Soberania de Memória (RAM/VRAM):** Modelos locais de 500 MB a 6 GB não podem residir indefinidamente no processo da UI Tauri ou do daemon CLI. Processos *worker* encerráveis precisam devolver 100% da RAM, VRAM e arenas Metal/CoreML/CUDA ao sistema operacional após o uso ou ociosidade.
- **Stealth e Execução Headless (ADR-0001 / ADR-0002):** `kage-core-cli` deve compilar e executar todo o fluxo `captura -> VAD -> STT -> diarização -> fila durável -> storage` sem depender de `AppKit`, `EventKit`, WebView ou Tauri.
- **Privacidade Verificável:** Quando o usuário selecionar `PrivacyProfile::AirGappedLocalOnly`, o sistema deve garantir estruturalmente zero tráfego de saída para APIs cloud.
- **Licenciamento Clean-Room (`AGENTS.md`):** O projeto `Biscotti` utiliza **PolyForm Perimeter 1.0.1** (não-OSI). A memória persistente de *voiceprints*, o isolamento em *workers* e a injeção de glossário presentes nesta RFC adotam exclusivamente princípios arquiteturais em design *clean-room*, sem copiar ou portar código do Biscotti. Motores e bibliotecas adotados devem usar licenças permissivas ou compatíveis (`MIT`, `Apache-2.0`, `BSD`).

### 1.3 Fronteira Hexagonal (Anel Interno vs. Anel Externo)

Seguindo o contrato inviolável de `AGENTS.md` e do ADR-0001, `kage-core-stt`, `kage-core-diarization`, `kage-core-router`, `kage-core-vad`, `kage-core-bus` e `kage-core-storage` pertencem ao **Anel Interno (`crates/core/*`)**. Nenhuma dessas crates pode depender de `crates/modules/*`, `tauri`, `typst`, `docx-rs` ou clientes de calendário.

#### Decisão de Inversão de Dependência Crítica (`rusqlite` e Bridge Swift)
1. **`kage-core-router` sem `rusqlite` direto:** `kage-core-router` define a trait/porta `DurableJobQueue` e fornece `InMemoryJobQueue` para testes unitários isolados. A implementação persistente `SqliteJobQueue` vive em `kage-core-storage` (que detém o pool/conexão de `_system/index.sqlite`) e é injetada na camada de composição (`kage-core-cli` ou `apps/desktop`).
2. **`kage-core-diarization` sem dependência de UI/Calendário:** Os nomes de convidados da reunião chegam exclusivamente via `kage_core_bus::SessionMetadata.attendees` e `SttRequest.hotwords`. A trait `VoiceprintStore` é definida em `kage-core-diarization` e implementada por `SqliteVoiceprintStore` em `kage-core-storage`.
3. **Separação de Targets no `native/macos-bridge/Package.swift`:** Atualmente `Package.swift` expõe um único target `KageMacBridge` agrupando `StealthWindow.swift` (`AppKit`), `EventKitCalendar.swift`, `ProcessTapCapture.swift` e `AppleSpeechEngine.swift`. Esta RFC estabelece a divisão do pacote Swift em targets isolados (`KageMacAudio`, `KageMacSpeech`, `KageMacCalendar`, `KageMacStealth`), mantendo opcionalmente um produto guarda-chuva `KageMacBridge` para a UI. Assim, `kage-core-stt` e `kage-core-cli` linkam estritamente `KageMacSpeech` (que importa apenas `Foundation`, `Speech` e `AVFoundation`/`CoreMedia`), sem puxar `AppKit` ou `EventKit` para o Core headless.

| Crate / Target | Anel | Dependências Permitidas | Dependências Proibidas |
| :--- | :--- | :--- | :--- |
| `kage-core-bus` | Interno | `chrono`, `serde`, `tokio`, `uuid` | Qualquer outro crate interno ou externo |
| `kage-core-router` | Interno | `async-trait`, `chrono`, `serde`, `thiserror`, `tokio` (`sync`/`time`), `tracing`, `uuid` | `rusqlite`, `reqwest`, `kage-core-storage`, `kage-mod-*`, Tauri |
| `kage-core-vad` | Interno | `ort`, `thiserror`, `tracing` | UI, rede, SQLite, `kage-mod-*` |
| `kage-core-stt` | Interno | `kage-core-bus`, `kage-core-router`, `kage-core-vad`, `tokio` (`process`/`io`), `reqwest` (feature `cloud`), `sha2`, `KageMacSpeech` (macOS) | `kage-mod-*`, `rusqlite`, `AppKit`, `EventKit`, Tauri |
| `kage-core-diarization` | Interno | `async-trait`, `serde`, `thiserror`, `uuid`, `kage-core-bus` (opcional p/ `SessionMetadata`) | `kage-mod-calendar`, `rusqlite` direto, UI |
| `kage-worker-stt` | Interno (Binário Isolado) | `whisper-rs`, `sherpa-rs`/`ort`, IPC framing (`serde_json`, `tokio`) | Tauri, `AppKit`, `kage-mod-*` |
| `kage-mod-summarizer` | Externo | `kage-core-bus`, `kage-core-router` | Captura direta de áudio, FFI Swift |

### 1.4 Fluxo Macro End-to-End

```mermaid
flowchart TD
    CA["kage-core-audio (Dual-Track: LocalMic e SystemAudio)"] --> Disk["kage-core-storage (Gravacao Incremental Anti-Crash)"]
    CA --> Vad["kage-core-vad (Silero ONNX Endpointing e Pre-Roll)"]
    Vad --> Router["kage-core-router (Policy Engine e Circuit Breaker)"]
    Router -->|"macOS OnDeviceNative"| Apple["KageMacSpeech (SpeechAnalyzer 26+ / SFSpeech 14-15)"]
    Router -->|"OnDeviceLocalModel"| Worker["kage-worker-stt (IPC Isolado: Whisper / Parakeet)"]
    Router -->|"CloudApi (Hybrid)"| Cloud["BYOK Cloud (Deepgram / Soniox / Groq / OpenAI / Gemini)"]
    Router -->|"Falha Total / Offline"| Queue["DurableJobQueue (SQLite em kage-core-storage)"]
    Apple --> Diar["kage-core-diarization (Canal Fisico + Embeddings ONNX + Voiceprints)"]
    Worker --> Diar
    Cloud --> Diar
    Diar --> Bus["kage-core-bus (TranscriptSegmentReady e ProviderFailover)"]
    Bus --> Storage["kage-core-storage (transcript.json / .txt / FTS5)"]
    Bus --> Mods["Anel Externo (kage-mod-summarizer / dictation / voice-studio / UI)"]
```

---

## 2. Comparação de Alternativas

Para decisões estruturais de runtime, diarização e roteamento, comparam-se o **Status Quo** (stub atual ou abordagem ingênua) e duas alternativas viáveis por eixo antes de consolidar a matriz multi-dimensão.

### 2.1 Eixo 1 — Execução de Motores Open Source Locais (`whisper.cpp` / Parakeet / Diarização)
- **Status Quo (In-Process no Binário Principal):** Linkar `whisper-rs` e `ort` diretamente no binário do Tauri (`apps/desktop`) e da CLI. Embora elimine latência de IPC (~0,2 ms), alocadores C++, caches de grafos CoreML/Metal e contextos CUDA retêm 1,5–6 GB de memória virtual/residente até o encerramento do app, além de um *segfault* ou OOM em C++ derrubar o processo inteiro — interrompendo a captura de áudio em andamento.
- **Alternativa 1A — Daemon Persistente Local via HTTP (estilo Ollama):** Um único servidor local permanente ouvindo em `127.0.0.1:<porta>`. Elimina *cold start* em chamadas frequentes, mas mantém memória alocada continuamente (ou exige um gerenciador interno complexo de LRU de modelos dentro do próprio daemon), expõe superfície HTTP local que demanda autenticação por token para evitar acesso por outros processos da máquina e dificulta o isolamento em falhas de GPU/driver.
- **Alternativa 1B — Processos Worker Efêmeros Isolados via IPC Binário (`kage-worker-stt`, Selecionada):** Subprocesso gerenciado por `kage-core-stt` usando `stdin`/`stdout` (ou Unix Domain Socket / Named Pipe) com *lazy spawn* e *idle shutdown* configurável (ex.: 60s–300s). Garante devolução de 100% da RAM/VRAM ao SO no encerramento, isola falhas C++/Metal/CUDA sem derrubar gravação ou UI, e não abre portas TCP.

### 2.2 Eixo 2 — Estratégia de Diarização e Identificação de Palestrantes
- **Status Quo (Sem Diarização / Transcrição Única Mixada):** Todos os trechos recebem `speaker_id: None`. Compromete atas executivas, atribuição de *action items* e busca semântica por pessoa.
- **Alternativa 2A — Apenas Separação Física de Canais (`LocalMic` vs. `SystemAudio`):** Custo computacional zero e precisão absoluta para chamadas 1:1. Porém, em reuniões de 3+ participantes, todo áudio vindo de `SystemAudio` colapsa no rótulo genérico `"Remoto"`.
- **Alternativa 2B — Diarização Híbrida em 3 Camadas (Canal Físico + Embeddings ONNX + Voiceprints Persistentes, Selecionada):** Usa o canal físico como verdade absoluta para `"Você"` (`LocalMic`) e aplica segmentação/embeddings ONNX (`pyannote` + WeSpeaker) apenas no `SystemAudio`, cruzando vetores contra `VoiceprintStore` persistente e `SessionMetadata.attendees` — com degradação graciosa para a Alternativa 2A se o modelo ONNX não estiver instalado ou em modo de economia extrema de bateria.

### 2.3 Eixo 3 — Roteamento de Modelos e Resiliência Offline
- **Status Quo (Seleção Estática / `if-else` sem Estado):** O usuário escolhe um provedor fixo; erros 429, expiração de token ou quedas de internet travam cada requisição no timeout completo ou perdem o chunk de transcrição.
- **Alternativa 3A — Roteador Reativo Puramente em Memória:** Executa failover imediato e backoff com *jitter* durante a sessão, mas perde pendências se o computador hibernar, ficar sem bateria em voo ou se o processo reiniciar antes da reconexão.
- **Alternativa 3B — Model Router Unificado com Circuit Breaker + `DurableJobQueue` (Selecionada):** Compartilha o mesmo motor de políticas, *Circuit Breaker* (`Closed`/`Open`/`HalfOpen`) e taxonomia de erros entre STT, LLM e TTS, desacoplando a persistência da fila via trait `DurableJobQueue` (implementada em SQLite por `kage-core-storage`), assegurando zero perda mesmo após dias offline.

### 2.4 Matriz Comparativa Multi-Dimensão

| Dimensão | Status Quo (In-Process + Canal Único + Estático) | Alternativa Intermediária (Daemon HTTP + Canal Físico + Router em Memória) | Arquitetura Selecionada (Workers Efêmeros + Diarização Híbrida + Router Durável) |
| :--- | :--- | :--- | :--- |
| **Arquitetura** | Monolítica em memória; alto risco de acoplamento com C++/Metal na UI | Daemon HTTP separado; menos acoplamento, porém estado volátil de fila | Micro-core hexagonal; workers isolados sem porta TCP; fila durável via porta `DurableJobQueue` |
| **Entrega (Delivery)** | Rápida no MVP, mas retrabalho severo ao adicionar Parakeet, voz persistente e LLM | Média; exige protocolo HTTP/auth local logo na Fase 1 | Incremental por traits: stub -> Apple Speech -> Worker IPC -> Diarização ONNX -> SQLite Queue |
| **Custo** | \$0 infra, porém maior desperdício de API cloud por falta de VAD/failover | \$0 infra; economia parcial com VAD | \$0 infra; maximiza uso de Apple Speech gratuito ($0) e corta 30–60% de chamadas cloud via Silero VAD |
| **Performance (Latência / RAM / VRAM)** | Sem IPC (~0 ms), mas retém 2–6 GB RAM/VRAM presos na UI; timeouts em série em falhas | Cold start único; retém 2–6 GB em background contínuo | Cold start worker ~0,4–1,5s mitigado por keep-alive de sessão; **0 MB RAM/VRAM** após *idle shutdown*; bypass em <1 ms com Circuit Open |
| **Segurança** | Crash C++ afeta todo o app; risco de envio acidental a cloud sem `PrivacyProfile` estrito | Porta loopback exposta exige bearer token e CORS rígido | Zero portas TCP locais no STT; `AirGappedLocalOnly` bloqueado antes de I/O; modelos verificados por SHA-256; chaves só por referência em cofre |
| **Operação** | Difícil diagnosticar vazamentos Metal/CUDA; perde fila se offline | Precisa supervisionar ciclo de vida de daemon externo/LaunchAgent extra | Supervisão automática pelo Core; auto-recuperação de jobs `InProgress` expirados após crash via *lease* SQLite |
| **Migração** | Difícil separar `kage-core-cli` headless sem duplicar binários pesados | Média; precisa migrar contratos de fila se adicionar persistência depois | Migração limpa por feature/adapter: traits já preservam contratos existentes em `kage-core-*` |
| **Rollback** | Requer recompilação monolítica | Desabilitar daemon e voltar ao Apple Speech | Flag em `router.toml` desativa worker/cloud/embeddings e cai instantaneamente para `AppleSpeech` + canal físico |
| **Teardown** | Memória de ML só libera ao fechar o Tauri | Requer sinal explícito para encerrar daemon | `IdleShutdown` automático encerra `kage-worker-stt`; remoção de `_system/models/<id>` limpa modelos sem tocar gravações |
| **Ownership** | Acoplado entre Core e App | Dividido entre Core e daemon | `kage-core-stt` (Engine/Worker), `kage-core-diarization` (Embeddings/Store), `kage-core-router` (Políticas/CB/Queue), `kage-core-storage` (SQLite) |

---

## 3. Especificação Técnica: Apple Speech Nativo no macOS (`KageMacSpeech`)

### 3.1 Separação de Targets Swift e Ponte C-ABI Segura
No macOS, o motor prioritário para STT on-device é o Apple Speech (`OnDeviceNative`), pois consome **0 MB extras** no instalador/portátil do `kage-koe` (modelos gerenciados pelo sistema operacional), opera no Apple Neural Engine (ANE) com eficiência energética superior e atende reuniões longas sem custo de API.

Para respeitar a fronteira hexagonal de `AGENTS.md`:
1. **`native/macos-bridge/Package.swift`** passa a declarar o target isolado `KageMacSpeech` contendo apenas `AppleSpeechEngine.swift` e `KageSpeechCBridge.swift`, linkando apenas frameworks sem UI (`Foundation`, `Speech`, `AVFoundation`, `CoreMedia`) — nunca `AppKit` ou `EventKit`.
2. **`kage-core-stt/build.rs`** (sob `#[cfg(target_os = "macos")]`) compila `KageMacSpeech` via `swift build` e linka estaticamente `libKageMacSpeech.a` + `-framework Speech -framework AVFoundation -framework CoreMedia`.
3. **Permissão TCC (`Info.plist`):** Declarar `NSSpeechRecognitionUsageDescription` tanto no bundle `KageKoe.app` quanto embutido no `Info.plist` linkado (`__TEXT,__info_plist`) do binário `kage-core` para funcionamento headless consistente, amparado pelo certificado *self-signed* persistente do ADR-0003.

### 3.2 Camada Primária (macOS 26 Tahoe+): `SpeechAnalyzer` e `SpeechTranscriber`
Introduzidos no macOS 26 (Speech framework moderno baseado em Swift Concurrency), `SpeechAnalyzer` e `SpeechTranscriber` substituem as limitações históricas do `SFSpeechRecognizer`:
- **Sem limite de 1 minuto:** projetado nativamente para fluxos contínuos de longa duração (reuniões de horas).
- **Resultados Voláteis vs. Finais:** `SpeechTranscriber` emite resultados incrementais via `AsyncSequence` (`transcriber.results`), distinguindo hipóteses parciais (`isFinal == false`, baixa latência para legenda/HUD em tempo real) de segmentos estabilizados (`isFinal == true`, com `AttributedString` carregando `audioTimeRange` por palavra/trecho).
- **Gerenciamento de Assets pelo Sistema (`AssetInventory`):** antes de marcar um idioma como `Ready`, o adaptador Swift verifica `SpeechTranscriber.supportedLocales` e `SpeechTranscriber.installedLocales`. Se o idioma for suportado mas o modelo ainda não estiver baixado no macOS, o estado retornado ao Router é `NeedsAssetDownload` (podendo disparar `AssetInventory.assetInstallationRequest(supporting:)` em background mediante consentimento/rede, enquanto o Router realiza failover imediato para `whisper_local` ou `cloud` sem bloquear a reunião).

### 3.3 Camada Fallback (macOS 14–15): `SFSpeechRecognizer` On-Device com *Sliding Re-sessioning*
Em macOS 14 (Sonoma) e 15 (Sequoia), `AppleSpeechEngine` recorre ao `SFSpeechRecognizer`:
- **Obrigatoriedade Local:** força `request.requiresOnDeviceRecognition = true` e valida `recognizer.supportsOnDeviceRecognition == true` antes de aceitar o idioma. Nunca envia áudio para servidores da Apple quando `requiresOnDeviceRecognition` falha.
- **Contorno do Limite de ~60s (*Sliding Re-sessioning* Guiado por VAD):**
  - `SFSpeechAudioBufferRecognitionTask` tende a encerrar ou degradar próximo a 60 segundos contínuos.
  - A sessão mantém uma janela máxima de **45–50 segundos** por task:
    - Entre `t = 42s` e `t = 48s`, o primeiro ponto de silêncio detectado pelo VAD (ou o limite duro em `t = 48s` caso haja fala ininterrupta) dispara a transição.
    - **Overlap de 1,5s (se corte forçado em fala contínua):** Um *ring buffer* de 1,5s de PCM recente alimenta imediatamente a nova `SFSpeechAudioBufferRecognitionTask` (`Task B`) antes de chamar `requestA.endAudio()` na `Task A`.
    - **Reconciliação:** O segmento final da `Task A` e os primeiros tokens da `Task B` passam por deduplicação por intervalo temporal (`overlap_window_ms`) e maior sufixo-prefixo comum de tokens normalizados, impedindo palavras duplicadas ou perdidas na emenda.
- **Hotwords no macOS 14–15:** `request.contextualStrings = hotwords` injeta nomes de participantes e termos do glossário diretamente no decoder do reconhecedor.

### 3.4 Checagem Prévia de Idiomas (`supports_language`)
Antes de `kage-core-router` incluir `apple_speech` na cadeia de execução:
1. O Router consulta `SttProvider::supports_language(locale)`.
2. `AppleSpeechProvider` normaliza tags BCP-47 (`pt-BR`, `en-US`, `es-ES`) e consulta um cache `RwLock<HashMap<String, AppleLocaleStatus>>` (invalidado apenas quando muda versão de OS ou após evento de download concluído de asset).
3. Em *cache miss*, chama via FFI `kage_speech_check_locale(locale_cstr)`:
   - Se `macOS >= 26`: verifica `SpeechTranscriber.supportedLocales` e se o módulo está em `installedLocales`.
   - Se `macOS 14–15`: verifica `SFSpeechRecognizer.supportedLocales()` + `recognizer.supportsOnDeviceRecognition` + autorização TCC (`authorized`).
4. Retorno `Unsupported` ou `NeedsDownload` (quando offline) faz `supports_language` retornar `false`, permitindo que `kage-core-router` roteie diretamente para `whisper_local` ou `parakeet_local` em microssegundos (ex.: reuniões em japonês/coreano ou idiomas não baixados no macOS).

### 3.5 Contrato C-ABI (`KageMacSpeech`) e Streaming de Hipóteses

#### Header C (`native/macos-bridge/include/kage_mac_speech.h`)

```c
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef enum {
    KAGE_SPEECH_LOCALE_UNSUPPORTED = 0,
    KAGE_SPEECH_LOCALE_NEEDS_DOWNLOAD = 1,
    KAGE_SPEECH_LOCALE_READY = 2,
    KAGE_SPEECH_TCC_DENIED = 3
} KageSpeechLocaleStatus;

typedef struct {
    uint64_t start_ms;
    uint64_t end_ms;
    const char* text_utf8;
    float confidence;      // -1.0 quando indisponivel pela API
    bool is_final;
    int32_t error_code;    // 0 = OK
    const char* error_utf8;
} KageSpeechEventC;

typedef void (*KageSpeechCallbackFn)(void* user_ctx, const KageSpeechEventC* event);

typedef struct KageSpeechSession KageSpeechSession;

const char* kage_speech_preferred_backend_name(void);

KageSpeechLocaleStatus kage_speech_check_locale(const char* locale_utf8);

KageSpeechSession* kage_speech_session_create(
    const char* locale_utf8,
    uint32_t sample_rate_hz,
    const char* const* hotwords_utf8,
    size_t hotwords_count,
    bool enable_volatile_partials,
    KageSpeechCallbackFn callback,
    void* user_ctx
);

int32_t kage_speech_push_pcm_f32(
    KageSpeechSession* session,
    const float* samples,
    size_t sample_count,
    uint64_t timestamp_ms
);

void kage_speech_session_finish(KageSpeechSession* session);
void kage_speech_session_destroy(KageSpeechSession* session);

#ifdef __cplusplus
}
#endif
```

#### Implementação Swift Conceitual (`AppleSpeechEngine.swift` + `KageSpeechCBridge.swift`)

```swift
import AVFoundation
import Foundation
import Speech

public enum AppleLocaleStatus: Int32 {
    case unsupported = 0
    case needsDownload = 1
    case ready = 2
    case tccDenied = 3
}

public struct SpeechStreamUpdate: Sendable {
    public let startMs: UInt64
    public let endMs: UInt64
    public let text: String
    public let confidence: Float?
    public let isFinal: Bool
}

public protocol AppleSpeechBackend: AnyObject, Sendable {
    func pushAudio(samples: UnsafeBufferPointer<Float>, timestampMs: UInt64) throws
    func finish()
}

public final class AppleSpeechEngine {
    public init() {}

    public func preferredBackendName() -> String {
        if #available(macOS 26.0, *) {
            return "SpeechAnalyzer"
        }
        return "SFSpeechRecognizer"
    }

    public func checkLocale(_ identifier: String) -> AppleLocaleStatus {
        guard SFSpeechRecognizer.authorizationStatus() == .authorized else {
            return .tccDenied
        }
        let locale = Locale(identifier: identifier)

        if #available(macOS 26.0, *) {
            // Verifica suporte e disponibilidade offline do modelo no macOS 26+.
            // Pseudocodigo aderente ao Speech framework moderno (SpeechTranscriber / AssetInventory).
            let supported = SpeechTranscriber.supportedLocales.contains {
                $0.identifier(.bcp47).caseInsensitiveCompare(locale.identifier(.bcp47)) == .orderedSame
            }
            if !supported { return .unsupported }
            let installed = SpeechTranscriber.installedLocales.contains {
                $0.identifier(.bcp47).caseInsensitiveCompare(locale.identifier(.bcp47)) == .orderedSame
            }
            return installed ? .ready : .needsDownload
        }

        guard let recognizer = SFSpeechRecognizer(locale: locale) else {
            return .unsupported
        }
        return recognizer.supportsOnDeviceRecognition ? .ready : .unsupported
    }

    public func createSession(
        localeIdentifier: String,
        sampleRateHz: Double,
        hotwords: [String],
        enableVolatilePartials: Bool,
        onEvent: @escaping @Sendable (Result<SpeechStreamUpdate, Error>) -> Void
    ) throws -> AppleSpeechBackend {
        let locale = Locale(identifier: localeIdentifier)
        if #available(macOS 26.0, *) {
            return try ModernSpeechAnalyzerBackend(
                locale: locale,
                sampleRateHz: sampleRateHz,
                hotwords: hotwords,
                enableVolatilePartials: enableVolatilePartials,
                onEvent: onEvent
            )
        }
        return try LegacySfSpeechBackend(
            locale: locale,
            sampleRateHz: sampleRateHz,
            hotwords: hotwords,
            enableVolatilePartials: enableVolatilePartials,
            onEvent: onEvent
        )
    }
}
```

> **Nota de Engenharia FFI (Rust):** O ponteiro `user_ctx` passado a `kage_speech_session_create` encapsula um `Arc<mpsc::UnboundedSender<SttStreamEvent>>` (ou canal bounded com `try_send` descartando apenas parciais antigos sob *backpressure*, nunca bloqueando a callback Swift!). O método `kage_speech_session_destroy` só libera o `Arc` após a `Task` Swift cancelar e drenar callbacks pendentes, prevenindo *use-after-free*.

### 3.6 Fluxo Temporal: Streaming e *Sliding Re-sessioning*

```mermaid
sequenceDiagram
    participant Audio as "kage-core-audio / VAD"
    participant Rust as "AppleSpeechProvider (kage-core-stt)"
    participant Bridge as "KageSpeechCBridge (Swift)"
    participant Engine as "SpeechAnalyzer 26+ ou SFSpeech 14-15"

    Rust->>Bridge: kage_speech_check_locale("pt-BR")
    Bridge-->>Rust: KAGE_SPEECH_LOCALE_READY
    Rust->>Bridge: kage_speech_session_create(locale, hotwords, volatile=true)
    Bridge->>Engine: Inicia Analyzer/Task A (t0 = 0ms)

    loop Streaming continuo (chunks 16kHz f32)
        Audio->>Rust: AudioFrame (20ms-500ms)
        Rust->>Bridge: kage_speech_push_pcm_f32(ptr, len, ts)
        Bridge->>Engine: Envia AVAudioPCMBuffer
        Engine-->>Bridge: Hipotese parcial (isFinal=false)
        Bridge-->>Rust: callback -> SttStreamEvent::Partial
        Rust-->>Audio: Publica no EventBus (is_final=false)
    end

    Note over Bridge,Engine: Fallback macOS 14-15 em 45s-50s (VAD silence ou overlap 1.5s)
    Bridge->>Engine: Abre Task B com ring-buffer 1.5s
    Bridge->>Engine: requestA.endAudio()
    Engine-->>Bridge: Final Task A (isFinal=true)
    Bridge->>Bridge: Deduplica prefixo/timestamps entre Task A e Task B
    Bridge-->>Rust: callback -> SttStreamEvent::Final
    Rust-->>Audio: Publica TranscriptSegmentReady (is_final=true)
```

---

## 4. Especificação Técnica: Motores Open Source em Workers Isolados e Gerenciador de Modelos

### 4.1 Processo Worker Isolado (`kage-worker-stt`)
Para cumprir o `AGENTS.md` (devolver 100% da RAM/VRAM ao SO) e manter `kage-core-stt` e `apps/desktop` livres de alocadores C++/Metal/CUDA persistentes:
- **Binário dedicado:** `kage-worker-stt` empacotado junto ao `KageKoe.app/Contents/Helpers/kage-worker-stt` (macOS) ou ao lado do executável (Windows/Linux/portátil).
- **Transporte IPC (`stdin`/`stdout` ou Socket Local):**
  - Canais padrão `stdin` e `stdout` usam **Length-Prefixed Binary Framing** (cabeçalho fixo de 8 bytes: `magic: u16 = 0x4B47`, `msg_type: u8`, `flags: u8`, `payload_len: u32 LE`, seguido do payload).
  - `stderr` do worker é redirecionado e ingerido via `tokio::io::BufReader` para `tracing::debug!(target: "kage_worker_stt")` — garantindo que logs de bibliotecas C++ (`whisper.cpp`, `onnxruntime`) **nunca corrompam o stream binário de `stdout`**.
  - Mensagens de controle (`LoadModel`, `HealthPing`, `Shutdown`, `ResultSegments`) serializam em JSON compacto; payloads de áudio (`TranscribePcmF32`) enviam `[header_json_len: u32][header_json][raw_pcm_f32_le_bytes]`, evitando o overhead de +33% de Base64 e parsing JSON sobre milhares de floats.
- **Política de Ciclo de Vida e Devolução de Memória:**
  1. **Lazy Spawn:** nenhum processo worker existe em repouso ao iniciar o app.
  2. **Keep-Alive durante Reunião:** enquanto chunks chegam, o modelo permanece quente em RAM/VRAM no worker (`idle_timeout_secs = 180` durante sessão ativa; `idle_timeout_secs = 45` em modo pós-processamento ou ditado pontual).
  3. **Idle Shutdown Determinístico:** ao expirar o temporizador de ociosidade (ou após `UnloadNow` explícito ao fim de lote), o supervisor em `kage-core-stt` envia `Shutdown`, aguarda 2.000 ms pela saída limpa e executa `child.kill()` caso trave. O kernel reclama imediatamente **100% da memória física, paged/wired allocations e contextos Metal/CUDA/CoreML**.
  4. **RSS Watchdog & Crash Recovery:** se o worker exceder `max_rss_mb` (ex.: `4096 MB` configurável) ou terminar inesperadamente (`SIGSEGV`/OOM), o supervisor mapeia a falha para `ProviderFailure::Transient`, não perde o chunk (já gravado em disco e retido no caller/queue), e o Router aciona fallback ou respawn com *backoff*.

### 4.2 Ciclo de Vida do Worker Isolado

```mermaid
sequenceDiagram
    participant Router as "kage-core-router"
    participant Sup as "WorkerSupervisor (kage-core-stt)"
    participant Proc as "kage-worker-stt (OS Process)"
    participant Kernel as "OS / Metal / CUDA"

    Router->>Sup: transcribe(SttRequest)
    Sup->>Proc: spawn kage-worker-stt --engine whisper
    Sup->>Proc: Frame LoadModel(model_path, accel=CoreML+Metal)
    Proc->>Kernel: Aloca pesos + buffers GPU/ANE (~1.5 GB)
    Proc-->>Sup: Frame Ready(rss_mb=1540)

    loop Chunks VAD ativos
        Sup->>Proc: Frame TranscribePcmF32(header + raw f32)
        Proc-->>Sup: Frame TranscriptSegments(segments)
        Sup-->>Router: Ok(segments)
    end

    Note over Sup,Proc: Nenhuma requisicao por idle_shutdown_secs (ex: 60s)
    Sup->>Proc: Frame Shutdown
    Proc->>Kernel: Libera contextos e encerra (exit 0)
    Kernel-->>Kernel: 100% RAM e VRAM devolvidas ao SO
```

### 4.3 Integração com `kage-core-vad` (Silero ONNX VAD)
`kage-core-vad` executa o modelo leve **Silero VAD v5 ONNX** (~2 MB) via `ort` antes do despacho ao Router:
- **Framing:** janelas de `512 samples` (32 ms a 16 kHz mono) passadas em `VoiceActivityDetector::process_frame`.
- **Speech Endpointing Segmenter (em `kage-core-stt`/`kage-core-vad`):**
  - Mantém *ring buffer* de **pre-roll de 250 ms** antes do gatilho de voz (`probability >= 0.50`) para não cortar a primeira sílaba.
  - Agrupa fala contínua até detectar silêncio consecutivo de **550 ms** (ditado) ou **700 ms** (reunião), respeitando teto máximo de janela (`max_segment_ms = 20_000 ms`) para manter latência previsível em discursos sem pausa.
  - Descarta trechos abaixo de `min_speech_ms = 250 ms` (cliques, tosse curta), eliminando alucinações clássicas do Whisper e economizando 30–60% das chamadas pagas em APIs cloud.

### 4.4 Backend Whisper (`whisper-rs` / `whisper.cpp`)
Executado exclusivamente dentro de `kage-worker-stt` (feature `engine-whisper`):
- **Aceleração por Plataforma:**
  - **macOS (Apple Silicon):** `CoreML` para o *encoder* (executando na ANE com baixíssimo consumo) + `Metal` para o *decoder* autoregressivo.
  - **Windows:** `CUDA` (placas NVIDIA) ou `Vulkan` / `DirectML` (iGPUs AMD/Intel).
  - **Linux:** `CUDA` ou `Vulkan`, com fallback CPU `AVX2`/`FMA`.
- **Perfis de Modelo Recomendados:**
  - `whisper-large-v3-turbo-q5_0` (~574 MB + ~500 MB CoreML encoder): padrão ouro para PT-BR, reuniões bilíngues e jargão técnico.
  - `whisper-medium-q5_0` (~539 MB) ou `whisper-small-q5_1` (~190 MB): fallback ultraleve para máquinas com 8 GB de RAM.
- **Guardrails Anti-Alucinação (`whisper_full_params`):**
  - `no_speech_thold = 0.60`
  - `logprob_thold = -1.0`
  - `entropy_thold = 2.4`
  - `condition_on_previous_text = false` em chunks isolados (ou limite rígido de 1 janela anterior para impedir loops repetitivos)
  - `suppress_blank = true` e `suppress_non_speech_tokens = true`
  - Injeção de `initial_prompt` a partir de `SttRequest.hotwords` (limitado a <= 180 tokens para preservar janela de contexto).

### 4.5 Backend NVIDIA Parakeet TDT v2/v3 (`sherpa-rs` / `ort` ONNX)
Executado no mesmo processo isolado `kage-worker-stt` (feature `engine-parakeet`):
- **Modelos:**
  - **`parakeet-tdt-0.6b-v2` (Int8/FP16 ONNX):** altíssima precisão e velocidade extrema para **Inglês (`en-*`)**.
  - **`parakeet-tdt-0.6b-v3` (Int8/FP16 ONNX):** suporte multilíngue europeu (~25 idiomas, incluindo Português, Inglês, Espanhol, Francês, Alemão — conforme matriz declarada no manifesto do modelo).
- **Por que incluir Parakeet junto ao Whisper:** Arquitetura *FastConformer + Token-and-Duration Transducer (TDT)* produz timestamps confiáveis de palavra/segmento com *Real-Time Factor* (RTF) tipicamente 3x–8x menor que Whisper Medium/Large em CPU e macOS, sem alucinações típicas de modelos *seq2seq* em ruídos residuais.
- **Execution Providers (`ort` / `sherpa-onnx`):** `CoreMLExecutionProvider` (macOS), `CUDAExecutionProvider` / `DirectMLExecutionProvider` (Windows), `CPUExecutionProvider` (Linux/fallback).
- **Hotwords no Parakeet:** injeção via *contextual biasing* (`hotwords_file` / `modeling_unit = "bpe"` + `hotwords_score = 1.5` no `sherpa-onnx`) quando ativado para o modelo TDT.

### 4.6 Gerenciador de Downloads e Verificação SHA-256 (`ModelManager`)
Alinhado com `kage-core-storage::WorkspacePaths::models_dir` (`<WorkspaceDir>/_system/models/`):
1. **Catálogo Assinado/Versionado (`models.manifest.json`):** contém `id`, `engine`, `version`, `quantization`, `languages`, `license`, `min_ram_mb`, `total_size_bytes` e lista de artefatos (`filename`, `url`, `size_bytes`, `sha256`, `unpack_zip`).
2. **Download Resumível Seguro:**
   - Baixa para `<models_dir>/.staging/<model_id>/<filename>.part` utilizando cabeçalhos HTTP `Range: bytes=<offset>-` quando o servidor suportar `Accept-Ranges: bytes`.
   - Aplica validação de tamanho máximo (`Content-Length` / `total_size_bytes`) para evitar exaustão de disco.
   - Em caso de arquivos ZIP (ex.: `encoder.mlmodelc.zip`), o extrator rejeita qualquer entrada com *path traversal* (`..`) ou symlink absoluto.
3. **Verificação SHA-256 Obrigatória + Swap Atômico:**
   - Calcula SHA-256 em streaming sobre o arquivo final baixado/descompactado.
   - Se o digest divergir do manifesto: exclui o diretório `.staging/<model_id>` e retorna `ModelError::ChecksumMismatch`. **Pesos sem verificação SHA-256 jamais são carregados pelo worker.**
   - Se todos os arquivos baterem: escreve `<staging>/.verified.json` (com timestamp e hashes) e executa `tokio::fs::rename` atômico de `.staging/<model_id>` para `<models_dir>/<model_id>`.

---

## 5. Especificação Técnica: Diarização Híbrida, Banco de Voiceprints e Vocabulário Customizado

### 5.1 Princípio Clean-Room (Conformidade de Licenciamento)
O Biscotti popularizou a combinação de trilhas físicas separadas + memória persistente de *voiceprints* + glossário customizado, mas está sob **PolyForm Perimeter 1.0.1**. A especificação abaixo é construída **100% do zero** sobre as primitivas do `kage-koe` (`AudioChannelSource`, `ort`, `VoiceprintStore`, `SessionMetadata`), utilizando apenas modelos abertos auditáveis (`pyannote` MIT / WeSpeaker Apache-2.0) e sem reaproveitar qualquer fonte externa proprietária ou restritiva.

### 5.2 Camada 1 — Separação Física de Canais (`LocalMic` vs. `SystemAudio`)
- **`AudioChannelSource::LocalMic`:** atribuído deterministicamente ao perfil local (`"you"` / `"Você"` com confiança `1.0`). Não desperdiça ciclos de CPU/ANE extraindo embeddings a cada fala sua (exceto se o usuário habilitar *self-enrollment* explícito para registrar seu próprio voiceprint quando usar áudio mixado no futuro).
  - *Mitigação de Bleed / Vazamento de Caixa de Som:* se o usuário estiver sem fones de ouvido, parte do `SystemAudio` pode vazar no `LocalMic`. Um detector opcional de razão de energia + atraso curto (`mic_rms / system_rms < 0.25` dentro de janela de 40 ms) suprime falsos turnos de `"Você"` causados por eco acústico.
- **`AudioChannelSource::SystemAudio`:** contém 1 ou mais participantes remotos; passa pela Camada 2 e Camada 3 para distinguir múltiplos interlocutores.
- **`AudioChannelSource::Mixed`:** usado apenas ao importar gravações mono externas; encaminha todo o áudio pelas Camadas 2 e 3 (incluindo o próprio voiceprint do usuário cadastrado no banco local).

### 5.3 Camada 2 — Segmentação (`pyannote` ONNX) + Embeddings Acústicos (WeSpeaker ONNX)
Executado em worker isolado sob demanda (ou modo acoplado ao lote de pós-processamento quando a bateria/CPU exigir):
1. **Segmentação de Turnos:** modelo `pyannote-segmentation-3.0` exportado para ONNX (`ort`) percorre `SystemAudio` em janelas deslizantes de `10s` (passo `2s`), identificando timestamps de troca de falante e marcação de *overlap*.
2. **Extração de Embeddings:** para cada trecho de falante contínuo com duração útil `>= 1.0s` (após filtrar silêncios do VAD), o extrator **WeSpeaker ResNet34-LM** (ou `wespeaker-voxceleb-resnet34` em ONNX) gera um vetor `Vec<f32>` de `256` dimensões normalizado em L2 (`||e||_2 = 1.0`).
   - Trechos `< 1.0s` (ex.: `"sim"`, `"certo"`) herdam o `speaker_id` do segmento adjacente do mesmo cluster ou recebem um embedding provisório sem atualizar o centroide persistente.
3. **Clustering Intra-Reunião:** utiliza **Online Cosine Clustering** em streaming (e refino **Agglomerative Hierarchical Clustering — AHC** opcional em `SessionCompleted`) com limiar `cluster_threshold = 0.70`, rotulando desconhecidos de forma estável dentro da reunião como `speaker_cluster_1` (`"Remoto 1"`), `speaker_cluster_2` (`"Remoto 2"`).

### 5.4 Camada 3 — Memória Persistente de Voiceprints e Cruzamento com Calendário
Ao comparar o embedding médio de um cluster remoto com `VoiceprintStore` (armazenado localmente em SQLite via `kage-core-storage`):

1. **Métrica de Similaridade:** Produto escalar entre vetores L2-normalizados (`cosine_similarity(e_obs, e_profile) ∈ [-1.0, 1.0]`).
2. **Prior Contextual via `SessionMetadata.attendees` (Zero Acoplamento com Calendário):**
   - `kage-core-diarization` recebe a lista de candidatos da reunião atual via `SessionMetadata.attendees` (ex.: `["joao@empresa.com", "Maria Souza"]`, preenchida previamente pelo `mod-calendar` no `SessionStarted`, ou vazia).
   - Perfis cujo `display_name` ou `email_hint` coincidem com os participantes da reunião recebem um *prior* controlado (`+0.04` no score efetivo, exigindo piso bruto mínimo `raw_cosine >= 0.62` para evitar falsos positivos quando um convidado diferente entra na sala).
3. **Regra de Decisão com Histerese:**
   - `score >= 0.78` (`auto_assign_threshold`): atribuição automática `SpeakerAssignment::MatchedVoiceprint { profile_id, display_name, confidence }`.
   - `0.65 <= score < 0.78` (`suggest_threshold`): atribuição provisória `SpeakerAssignment::SuggestedVoiceprint` (exibe `"Possível: Maria Souza?"` na UI para confirmação humana em 1 clique).
   - `score < 0.65`: mantém rótulo da reunião `SpeakerAssignment::AnonymousCluster { cluster_label: "Remoto 1" }`, pronto para ser nomeado pelo usuário pós-reunião — criando um novo `VoiceprintProfile` persistente para futuras reuniões.
4. **Atualização Incremental do Centróide (EMA — Exponential Moving Average):**
   - Apenas observações de alta qualidade (`duration_ms >= 2500`, zero *overlap*, confirmação humana ou `raw_cosine >= 0.85`) atualizam o perfil salvo:
     $$e_{\text{novo}} = \text{normalize}\big((1 - \alpha)\,e_{\text{atual}} + \alpha\,e_{\text{obs}}\big), \quad \alpha = \min(0.20, \tfrac{1}{\text{sample\_count} + 1})$$
   - Perfis marcados com `is_locked = true` nunca sofrem mutação automática.

### 5.5 Injeção de Vocabulário Customizado (*Hotwords* / Glossário)
O pipeline combina automaticamente antes de montar `SttRequest.hotwords`:
1. Glossário global editável do usuário (`_system/glossary.txt` ou tabela `glossary_terms` no SQLite: siglas de produto, clientes, nomes próprios).
2. Nomes e termos extraídos de `SessionMetadata.attendees`, `SessionMetadata.title` e `SessionMetadata.tags`.

| Motor STT | Mecanismo de Injeção de Hotwords | Guardrails |
| :--- | :--- | :--- |
| **Apple Speech (`KageMacSpeech`)** | `SFSpeechRecognitionRequest.contextualStrings` / hints de vocabulário no `SpeechTranscriber` | Limite prático de ~100–150 termos por sessão |
| **Whisper (`whisper-rs`)** | Construção determinística de `initial_prompt`: `"Glossário: <t1>, <t2>, ..."` | Truncar estritamente em `<= 180` tokens para evitar degradação/repetição |
| **Parakeet (`sherpa-onnx`)** | Arquivo/buffer temporário de hotwords + `hotwords_score = 1.5` | Aplicar apenas quando tokenizer BPE suportado pelo modelo |
| **Cloud APIs (BYOK)** | Deepgram (`keywords`/`keyterm`), Soniox (`context.terms`), OpenAI (`prompt`), Gemini (`system_instruction`) | Sanitizar caracteres de controle; truncar segundo quota da API |

---

## 6. Especificação Técnica: Model Router Unificado (STT, LLM e TTS)

### 6.1 Reutilização Cross-Domain
`kage-core-router` abstrai a execução resiliente através da trait genérica `RoutedProvider<Req, Res>` e do coordenador `ResilientRouter`, permitindo o mesmo núcleo de políticas, *Circuit Breaker* e fila durável atender:
- **`kage-core-stt` (`RouteDomain::Stt`):** cadeias entre Apple Speech, `whisper_local`, `parakeet_local` e APIs BYOK (`deepgram`, `soniox`, `groq`, `openai`, `gemini`, `elevenlabs_scribe`).
- **`kage-mod-summarizer` (`RouteDomain::Llm`):** cadeias entre `ollama`/`llama_cpp` local e APIs (`anthropic`, `gemini`, `openai`, `openrouter`) com fallback local garantido.
- **`kage-mod-voice-studio` (`RouteDomain::Tts`):** cadeias entre Layer 1 (`kokoro_onnx`), Layer 2 (`voicebox_sidecar`) e Layer 3 (`remote_voicebox` / cloud TTS).

### 6.2 Motor de Políticas (`RoutingPolicyEngine`)
Dada uma requisição com `RoutingRequestContext`:
1. **Filtro Inviolável de Privacidade (`PrivacyProfile`):**
   - `PrivacyProfile::AirGappedLocalOnly`: **rejeita qualquer provedor com `ProviderLocality::CloudApi`** antes de avaliar idioma, custo ou estado de rede. Se nenhum provedor local suportar a requisição, retorna erro ou enfileira localmente (`DurableJobQueue`) — nunca realiza chamada externa.
   - `PrivacyProfile::HybridWithLocalFallback`: permite provedores `CloudApi` conforme preferência da rota, mas garante que provedores locais elegíveis permaneçam na cauda da cadeia como rede de segurança.
2. **Filtro de Capacidades e Idioma:** descarta provedores que retornam `supports_language == false` ou que não atendem `requires_streaming` / `max_payload_bytes`.
3. **Seleção de Rota Ordenada:** consulta o mapa `[<domain>.language_routes]` (ex.: `[stt.language_routes]`, onde `pt-BR` -> `["apple_speech", "deepgram_nova3", "whisper_large_v3_turbo"]`; `en-US` -> `["apple_speech", "parakeet_tdt_v2", "deepgram_nova3"]`; fallback -> `default_chain`).
4. **Avaliação do Circuit Breaker:** provedores em `CircuitState::Open` são ignorados em `< 1 us` sem somar latência de timeout. Em `CircuitState::HalfOpen`, apenas **1 sonda concorrente** é liberada via *Single-Flight Probe Guard* (`AtomicBool` / `try_acquire_probe`), evitando que 10 chunks paralelos bombardeiem um provedor em recuperação.

### 6.3 Fluxo do Model Router Unificado

```mermaid
flowchart LR
    Req["Requisicao (STT / LLM / TTS + Contexto)"] --> Policy["Policy Engine (PrivacyProfile + Idioma + Latencia)"]
    Policy -->|"AirGappedLocalOnly"| LocalFilter["Filtra apenas OnDeviceNative / OnDeviceLocalModel"]
    Policy -->|"HybridWithLocalFallback"| HybridChain["Monta Cadeia P1 -> P2 -> P_Local"]
    LocalFilter --> Loop["Execucao Ordenada por Candidato"]
    HybridChain --> Loop

    Loop --> CB{"CircuitBreaker allow_request?"}
    CB -->|"Open (em cooldown)"| Next["Avanca para Proximo Candidato"]
    CB -->|"Closed / HalfOpen (1 sonda)"| Call["Executa Provedor"]

    Call -->|"Sucesso (200)"| RecordOk["record_success -> Fecha Circuito"] --> Done["Resposta Padronizada + Telemetria"]
    Call -->|"400 InvalidRequest"| Abort["Erro Estruturado (Sem Failover Cego)"]
    Call -->|"401 / 402 / 403 / 429 (>1.5s)"| Trip["Abre/Penaliza Circuito + Publica ProviderFailover"] --> Next
    Call -->|"5xx / Timeout / WorkerCrash"| Retry{"Orcamento permite retry?"}
    Retry -->|"Sim (<= max_retries)"| Jitter["Backoff Exponencial + Full Jitter"] --> Call
    Retry -->|"Esgotado"| Trip

    Next -->|"Sem mais candidatos"| Enqueue["DurableJobQueue.enqueue (Pending)"]
```

### 6.4 Taxonomia de Erros, Retry com Jitter e Política de Failover

| Origem / HTTP Status | Variante `ProviderFailure` | Ação no Provedor Atual | Failover (`should_failover`) | Impacto no Circuit Breaker |
| :--- | :--- | :--- | :--- | :--- |
| **`400 Bad Request`**, **`415 Unsupported Media`**, **`422 Unprocessable`** | `InvalidRequest` | Sem retry (erro de payload/formato; ex. re-fatiar chunk antes de reenviar `413`) | **Não (`false`)** | **Nenhum** (não penaliza saúde do provedor) |
| **`401 Unauthorized`**, **`403 Forbidden`** | `AuthOrQuota` | **0 retries** | **Sim (`true`) — Imediato** | Abre circuito imediatamente (cooldown longo, ex.: `600s`) + notifica UI via `ProviderFailover` |
| **`402 Payment Required`**, Quota esgotada | `AuthOrQuota` | **0 retries** | **Sim (`true`) — Imediato** | Abre circuito imediatamente (cooldown longo, ex.: `1800s`) |
| **`429 Too Many Requests`** | `RateLimited` | Retry apenas se `Retry-After <= 1500 ms` e `budget != RealtimeStrict` | **Sim (`true`) — Imediato** se `Retry-After > 1500 ms` ou streaming | Abre/respeita cooldown igual a `max(Retry-After, default_cooldown)` |
| **`500`**, **`502`**, **`503`**, **`504`** | `Transient` | Até `max_retries` (ex.: 2) com *Full Jitter* se orçamento permitir | **Sim (`true`)** após esgotar retries | `record_failure()`; abre após `failure_threshold` (ex.: 3) |
| **Timeout / DNS / TLS / Offline** | `Transient` | 0–1 retry rápido se houver tempo; aborta se erro for DNS/offline | **Sim (`true`)** | `record_failure()`; modo offline encurta falhas subsequentes para cair direto no local |
| **Worker IPC Crash / Timeout Local** | `Transient` | 1 tentativa de respawn limpo para novo worker | **Sim (`true`)** (ex. Parakeet -> Whisper -> Apple Speech) | `record_failure()`; isola engine defeituosa |

**Fórmula de Backoff Exponencial com Full Jitter:**
$$\text{delay\_ms}(attempt) = \text{Uniform}\Big(0, \;\min\big(\text{cap\_ms}, \;\text{base\_ms} \times 2^{attempt}\big)\Big)$$
Valores padrão recomendados: `base_ms = 250`, `cap_ms = 4_000`, `max_retries = 2` (limitado sempre ao `total_deadline_ms` restante da requisição para que um failover não acumule múltiplos timeouts longos).

### 6.5 Máquina de Estados do Circuit Breaker e da `DurableJobQueue`

```mermaid
stateDiagram-v2
    [*] --> Closed

    Closed --> Open : "consecutive_failures >= threshold ou 401/402/403"
    Open --> HalfOpen : "elapsed >= cooldown (ou Retry-After)"
    HalfOpen --> Closed : "probe_success >= success_threshold"
    HalfOpen --> Open : "probe_failed (reinicia cooldown)"

    state "Ciclo da DurableJobQueue" as QueueLifecycle {
        [*] --> Pending
        Pending --> InProgress : "claim_next (adquire lease_until)"
        InProgress --> Completed : "sucesso (commit idempotente)"
        InProgress --> RetryScheduled : "falha total transitoria (backoff + jitter)"
        InProgress --> Pending : "lease expirou apos crash do app"
        InProgress --> DeadLetter : "InvalidRequest permanente ou max_attempts"
        RetryScheduled --> InProgress : "now >= next_attempt_at"
    }
```

### 6.6 Fila Durável (`DurableJobQueue`) em SQLite via `kage-core-storage`
Para que nenhuma transcrição ou resumo se perca em modo avião, hibernação ou queda de energia:
- **Contrato Hexagonal:** `kage-core-router` define a trait assíncrona `DurableJobQueue` e os tipos `RouterJob`, `RouterJobStatus` e `InMemoryJobQueue`. `kage-core-storage` implementa `SqliteJobQueue` no banco `_system/index.sqlite` (em modo `WAL` com `synchronous = NORMAL`).
- **Schema SQL em `kage-core-storage` (`router_jobs` e `voiceprints`):**

```sql
-- Fila durável compartilhada para jobs resilientes de STT, LLM e TTS
CREATE TABLE IF NOT EXISTS router_jobs (
    id                TEXT PRIMARY KEY,              -- UUID v4
    domain            TEXT NOT NULL,                 -- 'stt' | 'llm' | 'tts'
    session_id        TEXT,                          -- UUID da sessão (opcional p/ LLM/TTS avulso)
    idempotency_key   TEXT NOT NULL UNIQUE,          -- sha256(domain + session_id + chunk/payload)
    privacy_profile   TEXT NOT NULL,                 -- 'air_gapped_local_only' | 'hybrid_with_local_fallback'
    payload_ref_json  TEXT NOT NULL,                 -- ponteiro leve para arquivo de áudio/chunk em disco + metadados (nunca BLOB pesado de PCM)
    status            TEXT NOT NULL,                 -- 'pending' | 'in_progress' | 'retry_scheduled' | 'completed' | 'dead_letter'
    attempts          INTEGER NOT NULL DEFAULT 0,
    max_attempts      INTEGER NOT NULL DEFAULT 12,
    next_attempt_at   INTEGER NOT NULL,              -- Unix epoch ms
    lease_until       INTEGER,                       -- Unix epoch ms para recuperação automática pós-crash
    last_error_kind   TEXT,
    last_error_msg    TEXT,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_router_jobs_due
    ON router_jobs (status, next_attempt_at)
    WHERE status IN ('pending', 'retry_scheduled');

CREATE INDEX IF NOT EXISTS idx_router_jobs_lease
    ON router_jobs (status, lease_until)
    WHERE status = 'in_progress';

-- Memória persistente de voiceprints (consumida via trait VoiceprintStore)
CREATE TABLE IF NOT EXISTS voiceprints (
    id                TEXT PRIMARY KEY,              -- UUID v4
    display_name      TEXT NOT NULL,
    email_hint        TEXT,
    embedding_f32     BLOB NOT NULL,                 -- Little-endian f32 L2-normalizado (ex: 256 * 4 = 1024 bytes)
    embedding_dim     INTEGER NOT NULL,
    sample_count      INTEGER NOT NULL DEFAULT 1,
    is_locked         INTEGER NOT NULL DEFAULT 0,
    last_seen_at      INTEGER,
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS glossary_terms (
    term              TEXT PRIMARY KEY,
    canonical_form    TEXT NOT NULL,
    boost_weight      REAL NOT NULL DEFAULT 1.5,
    language_hint     TEXT,
    created_at        INTEGER NOT NULL
);
```

- **Regra Crítica de Payload:** `payload_ref_json` referencia o caminho relativo do arquivo de áudio da sessão (`recordings/YYYY/MM/.../audio.opus` ou `.wav`) e os offsets `[start_ms, end_ms]`, evitando inflar o SQLite com megabytes de PCM em BLOB.
- **Background Drainer:** executa a cada tick (ou imediatamente após evento `NetworkRestored` / `ModelDownloaded` / startup do `kage-core` CLI), recupera automaticamente registros `in_progress` com `lease_until < now`, drena jobs devidos respeitando *Circuit Breaker* e grava resultados de forma idempotente em `transcript.json` + `transcript.txt` + FTS5.

---

## 7. Interfaces e Traits Rust de Produção

Todos os contratos abaixo preservam integralmente os símbolos já definidos em `kage-core-bus`, `kage-core-stt`, `kage-core-diarization`, `kage-core-router` e `kage-core-vad`, estendendo-os para uso em produção sem quebrar os stubs existentes.

### 7.1 `kage-core-router` — Contratos Genéricos, Circuit Breaker e `DurableJobQueue`

```rust
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::RwLock;
use uuid::Uuid;

// === Símbolos existentes preservados ===
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrivacyProfile {
    AirGappedLocalOnly,
    HybridWithLocalFallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Debug, Error)]
pub enum ProviderFailure {
    #[error("rate limit (429): {0}")]
    RateLimited(String),
    #[error("credencial/quota inválida (401/402/403): {0}")]
    AuthOrQuota(String),
    #[error("indisponibilidade temporária (5xx/timeout/rede): {0}")]
    Transient(String),
    #[error("requisição inválida (400): {0}")]
    InvalidRequest(String),
}

impl ProviderFailure {
    pub fn should_failover(&self) -> bool {
        !matches!(self, Self::InvalidRequest(_))
    }

    pub fn is_retryable_inline(&self) -> bool {
        matches!(self, Self::Transient(_) | Self::RateLimited(_))
    }

    /// Mapeia códigos HTTP de APIs externas para a taxonomia determinística do Router.
    pub fn from_http_status(status: u16, body_excerpt: impl Into<String>) -> Self {
        let msg = body_excerpt.into();
        match status {
            401..=403 => Self::AuthOrQuota(format!("HTTP {status}: {msg}")),
            429 => Self::RateLimited(format!("HTTP 429: {msg}")),
            500..=599 | 408 => Self::Transient(format!("HTTP {status}: {msg}")),
            400 | 404 | 413 | 415 | 422 => Self::InvalidRequest(format!("HTTP {status}: {msg}")),
            _ => Self::Transient(format!("HTTP {status}: {msg}")),
        }
    }
}

// === Extensões de Produção do Model Router ===

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteDomain {
    Stt,
    Llm,
    Tts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderLocality {
    OnDeviceNative,
    OnDeviceLocalModel,
    CloudApi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatencyTier {
    RealtimeStrict,
    Interactive,
    BatchBackground,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingContext {
    pub domain: RouteDomain,
    pub privacy_profile: PrivacyProfile,
    pub language: Option<String>,
    pub latency_tier: LatencyTier,
    pub requires_streaming: bool,
    pub idempotency_key: String,
    pub deadline_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub base_backoff_ms: u64,
    pub cap_backoff_ms: u64,
    pub max_inline_retry_after_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 2,
            base_backoff_ms: 250,
            cap_backoff_ms: 4_000,
            max_inline_retry_after_ms: 1_500,
        }
    }
}

#[async_trait]
pub trait RoutedProvider<Req, Res>: Send + Sync
where
    Req: Send + Sync,
    Res: Send + Sync,
{
    fn provider_id(&self) -> &str;
    fn locality(&self) -> ProviderLocality;
    fn supports_language(&self, locale: Option<&str>) -> bool;
    fn supports_streaming(&self) -> bool {
        false
    }
    async fn execute(&self, request: &Req) -> Result<Res, ProviderFailure>;
}

/// Circuit Breaker de produção com proteção de sonda única em HalfOpen.
#[derive(Debug)]
pub struct CircuitBreaker {
    failure_threshold: u32,
    cooldown: Duration,
    auth_cooldown: Duration,
    consecutive_failures: u32,
    opened_at: Option<Instant>,
    effective_cooldown: Duration,
    half_open_probe_in_flight: AtomicBool,
}

impl CircuitBreaker {
    pub fn new(failure_threshold: u32, cooldown: Duration) -> Self {
        Self {
            failure_threshold: failure_threshold.max(1),
            cooldown,
            auth_cooldown: Duration::from_secs(600),
            consecutive_failures: 0,
            opened_at: None,
            effective_cooldown: cooldown,
            half_open_probe_in_flight: AtomicBool::new(false),
        }
    }

    pub fn state(&self) -> CircuitState {
        match self.opened_at {
            None => CircuitState::Closed,
            Some(since) if since.elapsed() >= self.effective_cooldown => CircuitState::HalfOpen,
            Some(_) => CircuitState::Open,
        }
    }

    pub fn try_acquire_slot(&self) -> bool {
        match self.state() {
            CircuitState::Closed => true,
            CircuitState::Open => false,
            CircuitState::HalfOpen => self
                .half_open_probe_in_flight
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok(),
        }
    }

    /// Compatibilidade com o contrato síncrono original do stub.
    pub fn allow_request(&self) -> bool {
        !matches!(self.state(), CircuitState::Open)
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.opened_at = None;
        self.effective_cooldown = self.cooldown;
        self.half_open_probe_in_flight.store(false, Ordering::Release);
    }

    /// Compatibilidade com o contrato original do stub (`Transient`).
    pub fn record_failure(&mut self) {
        self.record_failure_with_kind(&ProviderFailure::Transient(
            "generic failure".to_string(),
        ));
    }

    pub fn record_failure_with_kind(&mut self, failure: &ProviderFailure) {
        self.half_open_probe_in_flight.store(false, Ordering::Release);
        match failure {
            ProviderFailure::InvalidRequest(_) => {}
            ProviderFailure::AuthOrQuota(_) => {
                self.consecutive_failures = self.failure_threshold;
                self.effective_cooldown = self.auth_cooldown;
                self.opened_at = Some(Instant::now());
            }
            ProviderFailure::RateLimited(_) => {
                self.consecutive_failures = self.failure_threshold;
                self.effective_cooldown = self.cooldown;
                self.opened_at = Some(Instant::now());
            }
            ProviderFailure::Transient(_) => {
                self.consecutive_failures += 1;
                if self.consecutive_failures >= self.failure_threshold {
                    self.effective_cooldown = self.cooldown;
                    self.opened_at = Some(Instant::now());
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouterJobStatus {
    Pending,
    InProgress,
    RetryScheduled,
    Completed,
    DeadLetter,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterJob {
    pub id: Uuid,
    pub domain: RouteDomain,
    pub session_id: Option<Uuid>,
    pub idempotency_key: String,
    pub privacy_profile: PrivacyProfile,
    pub payload_ref_json: String,
    pub status: RouterJobStatus,
    pub attempts: u32,
    pub max_attempts: u32,
    pub next_attempt_at: DateTime<Utc>,
    pub lease_until: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(Debug, Error)]
pub enum QueueError {
    #[error("erro de persistência na fila durável: {0}")]
    Backend(String),
}

/// Porta abstrata da fila durável: implementada em memória (testes) e SQLite (`kage-core-storage`).
#[async_trait]
pub trait DurableJobQueue: Send + Sync {
    async fn enqueue(&self, job: RouterJob) -> Result<(), QueueError>;
    async fn claim_due_jobs(
        &self,
        domain: RouteDomain,
        limit: usize,
        lease_duration: Duration,
    ) -> Result<Vec<RouterJob>, QueueError>;
    async fn mark_completed(&self, job_id: Uuid) -> Result<(), QueueError>;
    async fn schedule_retry(
        &self,
        job_id: Uuid,
        next_attempt_at: DateTime<Utc>,
        error_summary: &str,
    ) -> Result<(), QueueError>;
    async fn mark_dead_letter(&self, job_id: Uuid, error_summary: &str) -> Result<(), QueueError>;
}

/// Callback desacoplado de observabilidade para emitir `CoreEvent::ProviderFailover`.
pub trait RouterEventSink: Send + Sync {
    fn on_failover(&self, domain: RouteDomain, from: &str, to: &str, reason: &str);
}

#[derive(Debug, Error)]
pub enum RouterExecutionError {
    #[error("requisição rejeitada sem failover: {0}")]
    NonRetryable(#[from] ProviderFailure),
    #[error("todos os provedores falharam; job enfileirado ({job_id})")]
    AllProvidersExhaustedQueued { job_id: Uuid },
    #[error("todos os provedores falharam e não foi possível enfileirar: {0}")]
    ExhaustedAndQueueFailed(String),
}

/// Implementação de referência em memória da `DurableJobQueue` para testes isolados.
#[derive(Default)]
pub struct InMemoryJobQueue {
    jobs: RwLock<HashMap<Uuid, RouterJob>>,
}

/// Orquestrador unificado reutilizado por STT (`kage-core-stt`), LLM (`kage-mod-summarizer`)
/// e TTS (`kage-mod-voice-studio`).
pub struct ResilientRouter<Req, Res>
where
    Req: Send + Sync,
    Res: Send + Sync,
{
    providers: HashMap<String, Arc<dyn RoutedProvider<Req, Res>>>,
    breakers: RwLock<HashMap<String, CircuitBreaker>>,
    retry_policy: RetryPolicy,
    queue: Arc<dyn DurableJobQueue>,
    event_sink: Option<Arc<dyn RouterEventSink>>,
}

impl<Req, Res> ResilientRouter<Req, Res>
where
    Req: Send + Sync,
    Res: Send + Sync,
{
    pub fn new(
        providers: Vec<Arc<dyn RoutedProvider<Req, Res>>>,
        retry_policy: RetryPolicy,
        queue: Arc<dyn DurableJobQueue>,
        event_sink: Option<Arc<dyn RouterEventSink>>,
    ) -> Self {
        let mut map = HashMap::with_capacity(providers.len());
        let mut breakers = HashMap::with_capacity(providers.len());
        for provider in providers {
            let id = provider.provider_id().to_string();
            breakers.insert(id.clone(), CircuitBreaker::new(3, Duration::from_secs(120)));
            map.insert(id, provider);
        }
        Self {
            providers: map,
            breakers: RwLock::new(breakers),
            retry_policy,
            queue,
            event_sink,
        }
    }

    /// Filtra candidatos preservando estritamente `PrivacyProfile::AirGappedLocalOnly`.
    pub fn select_candidates(&self, ctx: &RoutingContext, ordered_ids: &[String]) -> Vec<String> {
        ordered_ids
            .iter()
            .filter(|id| {
                self.providers.get(id.as_str()).is_some_and(|p| {
                    let privacy_ok = match ctx.privacy_profile {
                        PrivacyProfile::AirGappedLocalOnly => {
                            !matches!(p.locality(), ProviderLocality::CloudApi)
                        }
                        PrivacyProfile::HybridWithLocalFallback => true,
                    };
                    let stream_ok = !ctx.requires_streaming || p.supports_streaming();
                    privacy_ok && stream_ok && p.supports_language(ctx.language.as_deref())
                })
            })
            .cloned()
            .collect()
    }
}
```

### 7.2 `kage-core-stt` — Streaming, Workers IPC, Gerenciador de Modelos e Ponte Router

```rust
use std::path::PathBuf;

use async_trait::async_trait;
use kage_core_bus::{AudioChannelSource, SessionId, TranscriptSegment};
use kage_core_router::{ProviderFailure, ProviderLocality, RoutedProvider};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;

// === Símbolos existentes preservados ===
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SttRequest {
    pub session_id: SessionId,
    pub channel: AudioChannelSource,
    pub sample_rate_hz: u32,
    pub pcm_samples: Vec<f32>,
    pub language_hint: Option<String>,
    pub hotwords: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SttLocality {
    OnDeviceNative,
    OnDeviceLocalModel,
    CloudApi,
}

impl From<SttLocality> for ProviderLocality {
    fn from(value: SttLocality) -> Self {
        match value {
            SttLocality::OnDeviceNative => Self::OnDeviceNative,
            SttLocality::OnDeviceLocalModel => Self::OnDeviceLocalModel,
            SttLocality::CloudApi => Self::CloudApi,
        }
    }
}

#[async_trait]
pub trait SttProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn locality(&self) -> SttLocality;
    fn supports_language(&self, locale: &str) -> bool;
    async fn transcribe(&self, request: &SttRequest) -> Result<Vec<TranscriptSegment>, ProviderFailure>;
}

// === Extensões de Streaming (Apple Speech / WebSockets Cloud) ===

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SttStreamEvent {
    Hypothesis { segment: TranscriptSegment },
    Completed,
    Failed { reason: String },
}

#[async_trait]
pub trait SttStreamSession: Send {
    async fn push_pcm(&mut self, samples: &[f32], timestamp_ms: u64) -> Result<(), ProviderFailure>;
    async fn finish(&mut self) -> Result<(), ProviderFailure>;
}

#[async_trait]
pub trait StreamingSttProvider: SttProvider {
    async fn start_stream(
        &self,
        session_id: SessionId,
        channel: AudioChannelSource,
        locale: &str,
        hotwords: &[String],
    ) -> Result<(Box<dyn SttStreamSession>, mpsc::Receiver<SttStreamEvent>), ProviderFailure>;
}

/// Adaptador que permite a qualquer `SttProvider` participar do `kage-core-router` unificado.
pub struct SttRoutedAdapter<P: SttProvider> {
    inner: P,
}

impl<P: SttProvider> SttRoutedAdapter<P> {
    pub fn new(inner: P) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl<P: SttProvider> RoutedProvider<SttRequest, Vec<TranscriptSegment>> for SttRoutedAdapter<P> {
    fn provider_id(&self) -> &str {
        self.inner.id()
    }
    fn locality(&self) -> ProviderLocality {
        self.inner.locality().into()
    }
    fn supports_language(&self, locale: Option<&str>) -> bool {
        locale.map_or(true, |l| self.inner.supports_language(l))
    }
    async fn execute(&self, request: &SttRequest) -> Result<Vec<TranscriptSegment>, ProviderFailure> {
        self.inner.transcribe(request).await
    }
}

// === Supervisão de Worker Isolado e Gerenciador de Modelos ===

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalWorkerEngine {
    WhisperCpp,
    ParakeetTdtOnnx,
    PyannoteDiarization,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerSupervisorConfig {
    pub worker_binary_path: PathBuf,
    pub engine: LocalWorkerEngine,
    pub model_dir: PathBuf,
    pub idle_shutdown_secs: u64,
    pub max_rss_mb: u64,
    pub spawn_timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelArtifactSpec {
    pub filename: String,
    pub url: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub unpack_zip: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCatalogEntry {
    pub id: String,
    pub engine: LocalWorkerEngine,
    pub version: String,
    pub quantization: String,
    pub languages: Vec<String>,
    pub license: String,
    pub min_ram_mb: u64,
    pub artifacts: Vec<ModelArtifactSpec>,
}

#[derive(Debug, Error)]
pub enum ModelManagerError {
    #[error("erro de I/O ao gerenciar modelo: {0}")]
    Io(#[from] std::io::Error),
    #[error("falha de checksum SHA-256 em {file}: esperado {expected}, obtido {actual}")]
    ChecksumMismatch { file: String, expected: String, actual: String },
    #[error("erro de rede ao baixar modelo: {0}")]
    Download(String),
    #[error("arquivo inválido ou tentativa de path traversal no pacote: {0}")]
    UnsafeArchive(String),
}

#[async_trait]
pub trait ModelManager: Send + Sync {
    async fn is_model_verified(&self, model_id: &str) -> bool;
    async fn ensure_model_ready(
        &self,
        entry: &ModelCatalogEntry,
        progress_tx: Option<mpsc::Sender<DownloadProgress>>,
    ) -> Result<PathBuf, ModelManagerError>;
    async fn remove_model(&self, model_id: &str) -> Result<(), ModelManagerError>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub verifying_sha256: bool,
}
```

### 7.3 `kage-core-diarization` — Diarização Híbrida, Embeddings e Hotwords

```rust
use async_trait::async_trait;
use kage_core_bus::{AudioChannelSource, SessionMetadata, TranscriptSegment};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

// === Símbolos existentes preservados ===
#[derive(Debug, Error)]
pub enum DiarizationError {
    #[error("modelo de diarização indisponível: {0}")]
    ModelUnavailable(String),
    #[error("erro ao consultar voiceprints locais: {0}")]
    Store(String),
    #[error("buffer de áudio inválido para extração de embedding: {0}")]
    InvalidAudio(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceprintProfile {
    pub id: Uuid,
    pub display_name: String,
    pub embedding: Vec<f32>,
}

#[async_trait]
pub trait VoiceprintStore: Send + Sync {
    async fn match_speaker(
        &self,
        embedding: &[f32],
        threshold: f32,
    ) -> Result<Option<VoiceprintProfile>, DiarizationError>;
    async fn upsert_profile(&self, profile: VoiceprintProfile) -> Result<(), DiarizationError>;
}

// === Extensões Híbridas de Produção ===

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceprintPolicy {
    pub auto_assign_threshold: f32, // ex: 0.78
    pub suggest_threshold: f32,     // ex: 0.65
    pub cluster_threshold: f32,     // ex: 0.70
    pub attendee_prior_bonus: f32,  // ex: 0.04
    pub attendee_raw_floor: f32,    // ex: 0.62
    pub ema_alpha_cap: f32,         // ex: 0.20
    pub min_embedding_duration_ms: u64,
}

impl Default for VoiceprintPolicy {
    fn default() -> Self {
        Self {
            auto_assign_threshold: 0.78,
            suggest_threshold: 0.65,
            cluster_threshold: 0.70,
            attendee_prior_bonus: 0.04,
            attendee_raw_floor: 0.62,
            ema_alpha_cap: 0.20,
            min_embedding_duration_ms: 1_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SpeakerResolution {
    LocalPhysicalOwner { label: String },
    MatchedVoiceprint { profile_id: Uuid, display_name: String, score: f32 },
    SuggestedVoiceprint { profile_id: Uuid, display_name: String, score: f32 },
    SessionCluster { cluster_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcousticTurn {
    pub start_ms: u64,
    pub end_ms: u64,
    pub channel: AudioChannelSource,
    pub is_overlapped: bool,
    pub embedding: Option<Vec<f32>>,
}

#[async_trait]
pub trait SpeakerEmbedder: Send + Sync {
    fn embedding_dim(&self) -> usize;
    async fn segment_and_embed(
        &self,
        sample_rate_hz: u32,
        pcm_mono: &[f32],
    ) -> Result<Vec<AcousticTurn>, DiarizationError>;
}

#[async_trait]
pub trait HybridDiarizer: Send + Sync {
    async fn assign_speakers(
        &self,
        segments: Vec<TranscriptSegment>,
        system_audio_pcm_16khz: Option<&[f32]>,
        metadata: &SessionMetadata,
    ) -> Result<Vec<TranscriptSegment>, DiarizationError>;
}

/// Calcula similaridade de cosseno para vetores L2-normalizados.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0_f32, 0.0_f32, 0.0_f32);
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= f32::EPSILON { 0.0 } else { (dot / denom).clamp(-1.0, 1.0) }
}
```

### 7.4 Integração com `kage-core-bus`, `kage-core-vad` e Anel Externo (`kage-mod-summarizer`)

```rust
use std::sync::Arc;
use kage_core_bus::{CoreEvent, EventBus};
use kage_core_router::{RouteDomain, RouterEventSink};
use kage_core_vad::{VadDecision, VadError, VoiceActivityDetector};

/// Ponte de observabilidade entre `kage-core-router` e `kage-core-bus`.
pub struct BusRouterEventSink {
    bus: Arc<EventBus>,
}

impl RouterEventSink for BusRouterEventSink {
    fn on_failover(&self, domain: RouteDomain, from: &str, to: &str, reason: &str) {
        self.bus.publish(CoreEvent::ProviderFailover {
            domain: format!("{domain:?}").to_lowercase(),
            from_provider: from.to_string(),
            to_provider: to.to_string(),
            reason: reason.to_string(),
        });
    }
}

/// Orquestrador de pré-filtragem Silero VAD antes do despacho para `SttRequest`.
pub fn gate_vad_frame(
    vad: &mut dyn VoiceActivityDetector,
    pcm_16khz_512: &[f32],
) -> Result<VadDecision, VadError> {
    vad.process_frame(pcm_16khz_512)
}
```

- **Consumidores do Anel Externo (`kage-mod-summarizer`, `kage-mod-voice-studio`, `kage-mod-dictation`):**
  - `kage-mod-summarizer` instancia `ResilientRouter<SummaryRequest, SummaryOutput>` com `RouteDomain::Llm` (ex.: `claude_sonnet -> gemini_flash -> ollama_local`), preservando exatamente o mesmo `PrivacyProfile`, `CircuitBreaker` e `DurableJobQueue` (`domain = 'llm'`).
  - `kage-mod-dictation` reutiliza `kage-core-audio` (`CaptureMode::MicOnly`) + `kage-core-vad` + `kage-core-stt` com `LatencyTier::RealtimeStrict` e rota `dictation_low_latency_chain`.
  - Os segmentos finais emitidos por `kage-core-stt` + `kage-core-diarization` são publicados em `EventBus::publish(CoreEvent::TranscriptSegmentReady { segment })` para atualização imediata da UI e persistência por `kage-core-storage`.

---

## 8. Schemas de Configuração (TOML e JSON Schema)

### 8.1 Configuração Canônica do Router (`router.toml`)
> **Segurança:** API keys **nunca** são armazenadas em `router.toml`. O campo `api_key_ref` referencia a entrada no cofre do SO (macOS Keychain / Windows Credential Manager / Linux Secret Service via `keyring`) ou variável de ambiente explícita.

```toml
schema_version = 1
privacy_profile = "hybrid_with_local_fallback" # ou "air_gapped_local_only"

[circuit_breaker]
failure_threshold = 3
cooldown_secs = 120
auth_error_cooldown_secs = 600
quota_error_cooldown_secs = 1800

[retry]
max_retries = 2
base_backoff_ms = 250
cap_backoff_ms = 4000
max_inline_retry_after_ms = 1500

[durable_queue]
enabled = true
max_attempts = 12
lease_secs = 90
drain_interval_secs = 30

[workers.stt]
idle_shutdown_secs = 90
max_rss_mb = 4096
spawn_timeout_ms = 5000
preferred_acceleration = "auto" # auto | coreml_metal | cuda | vulkan | cpu

# === Domínio STT (kage-core-stt) ===
[stt]
default_chain = ["apple_speech", "whisper_large_v3_turbo", "deepgram_nova3"]
dictation_low_latency_chain = ["apple_speech", "parakeet_tdt_v3", "groq_whisper"]

[stt.language_routes]
"pt-BR" = ["apple_speech", "deepgram_nova3", "whisper_large_v3_turbo"]
"en-US" = ["apple_speech", "parakeet_tdt_v2", "deepgram_nova3"]
"multilingual" = ["soniox_rt", "whisper_large_v3_turbo", "deepgram_nova3"]

[stt.providers.apple_speech]
locality = "on_device_native"
enabled = true
prefer_speech_analyzer_macos26 = true
legacy_resession_secs = 46
legacy_overlap_ms = 1500

[stt.providers.whisper_large_v3_turbo]
locality = "on_device_local_model"
enabled = true
model_id = "whisper-large-v3-turbo-q5_0"
no_speech_thold = 0.60
condition_on_previous_text = false

[stt.providers.parakeet_tdt_v2]
locality = "on_device_local_model"
enabled = true
model_id = "parakeet-tdt-0.6b-v2-int8"
hotwords_score = 1.5

[stt.providers.deepgram_nova3]
locality = "cloud_api"
enabled = true
endpoint = "wss://api.deepgram.com/v1/listen"
model = "nova-3"
api_key_ref = "keychain://kage-koe/deepgram"
timeout_ms = 8000

[stt.providers.soniox_rt]
locality = "cloud_api"
enabled = true
endpoint = "wss://stt-rt.soniox.com/transcribe-websocket"
api_key_ref = "keychain://kage-koe/soniox"
timeout_ms = 8000

[stt.providers.groq_whisper]
locality = "cloud_api"
enabled = true
endpoint = "https://api.groq.com/openai/v1/audio/transcriptions"
model = "whisper-large-v3-turbo"
api_key_ref = "keychain://kage-koe/groq"
timeout_ms = 12000

# === Domínio LLM (kage-mod-summarizer) ===
[llm]
default_chain = ["claude_sonnet", "gemini_flash", "ollama_local"]

[llm.providers.claude_sonnet]
locality = "cloud_api"
enabled = true
api_key_ref = "keychain://kage-koe/anthropic"
timeout_ms = 45000

[llm.providers.gemini_flash]
locality = "cloud_api"
enabled = true
api_key_ref = "keychain://kage-koe/gemini"
timeout_ms = 35000

[llm.providers.ollama_local]
locality = "on_device_local_model"
enabled = true
endpoint = "http://127.0.0.1:11434"
model = "qwen2.5:14b-instruct"
timeout_ms = 120000

# === Domínio TTS (kage-mod-voice-studio) ===
[tts]
default_chain = ["kokoro_embedded_onnx", "voicebox_sidecar", "elevenlabs_tts"]
```

### 8.2 JSON Schema para Validação de `router.toml` / `router_config.json`

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://kage-koe.local/schemas/router-config.v1.json",
  "title": "KageKoeModelRouterConfig",
  "type": "object",
  "required": ["schema_version", "privacy_profile", "circuit_breaker", "retry", "stt"],
  "additionalProperties": false,
  "properties": {
    "schema_version": { "type": "integer", "const": 1 },
    "privacy_profile": {
      "type": "string",
      "enum": ["air_gapped_local_only", "hybrid_with_local_fallback"]
    },
    "circuit_breaker": {
      "type": "object",
      "required": ["failure_threshold", "cooldown_secs"],
      "properties": {
        "failure_threshold": { "type": "integer", "minimum": 1, "maximum": 20 },
        "cooldown_secs": { "type": "integer", "minimum": 5, "maximum": 3600 },
        "auth_error_cooldown_secs": { "type": "integer", "minimum": 60, "maximum": 86400 },
        "quota_error_cooldown_secs": { "type": "integer", "minimum": 60, "maximum": 86400 }
      }
    },
    "retry": {
      "type": "object",
      "required": ["max_retries", "base_backoff_ms", "cap_backoff_ms"],
      "properties": {
        "max_retries": { "type": "integer", "minimum": 0, "maximum": 5 },
        "base_backoff_ms": { "type": "integer", "minimum": 50, "maximum": 10000 },
        "cap_backoff_ms": { "type": "integer", "minimum": 100, "maximum": 60000 },
        "max_inline_retry_after_ms": { "type": "integer", "minimum": 0, "maximum": 10000 }
      }
    },
    "durable_queue": {
      "type": "object",
      "properties": {
        "enabled": { "type": "boolean" },
        "max_attempts": { "type": "integer", "minimum": 1, "maximum": 100 },
        "lease_secs": { "type": "integer", "minimum": 10, "maximum": 3600 },
        "drain_interval_secs": { "type": "integer", "minimum": 5, "maximum": 3600 }
      }
    },
    "workers": {
      "type": "object",
      "properties": {
        "stt": {
          "type": "object",
          "properties": {
            "idle_shutdown_secs": { "type": "integer", "minimum": 10, "maximum": 3600 },
            "max_rss_mb": { "type": "integer", "minimum": 512, "maximum": 65536 },
            "spawn_timeout_ms": { "type": "integer", "minimum": 500, "maximum": 30000 },
            "preferred_acceleration": {
              "type": "string",
              "enum": ["auto", "coreml_metal", "cuda", "vulkan", "cpu"]
            }
          }
        }
      }
    },
    "stt": { "$ref": "#/$defs/domainConfig" },
    "llm": { "$ref": "#/$defs/domainConfig" },
    "tts": { "$ref": "#/$defs/domainConfig" }
  },
  "$defs": {
    "domainConfig": {
      "type": "object",
      "required": ["default_chain"],
      "properties": {
        "default_chain": {
          "type": "array",
          "minItems": 1,
          "items": { "type": "string", "minLength": 1 }
        },
        "dictation_low_latency_chain": {
          "type": "array",
          "items": { "type": "string", "minLength": 1 }
        },
        "language_routes": {
          "type": "object",
          "additionalProperties": {
            "type": "array",
            "minItems": 1,
            "items": { "type": "string", "minLength": 1 }
          }
        },
        "providers": {
          "type": "object",
          "additionalProperties": { "$ref": "#/$defs/providerEntry" }
        }
      }
    },
    "providerEntry": {
      "type": "object",
      "required": ["locality", "enabled"],
      "properties": {
        "locality": {
          "type": "string",
          "enum": ["on_device_native", "on_device_local_model", "cloud_api"]
        },
        "enabled": { "type": "boolean" },
        "model": { "type": "string" },
        "model_id": { "type": "string" },
        "endpoint": { "type": "string", "format": "uri" },
        "api_key_ref": {
          "type": "string",
          "pattern": "^(keychain://|env://).+"
        },
        "timeout_ms": { "type": "integer", "minimum": 500, "maximum": 600000 }
      },
      "allOf": [
        {
          "if": { "properties": { "locality": { "const": "cloud_api" } } },
          "then": { "required": ["api_key_ref"] }
        }
      ]
    }
  }
}
```

### 8.3 Schema JSON do Manifesto de Modelos (`models.manifest.json`)

```json
{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://kage-koe.local/schemas/models-manifest.v1.json",
  "title": "KageKoeModelsManifest",
  "type": "object",
  "required": ["manifest_version", "models"],
  "properties": {
    "manifest_version": { "type": "integer", "minimum": 1 },
    "models": {
      "type": "array",
      "items": {
        "type": "object",
        "required": ["id", "engine", "version", "quantization", "languages", "license", "min_ram_mb", "artifacts"],
        "properties": {
          "id": { "type": "string", "pattern": "^[a-z0-9._-]+$" },
          "engine": {
            "type": "string",
            "enum": ["whisper_cpp", "parakeet_tdt_onnx", "pyannote_diarization", "silero_vad"]
          },
          "version": { "type": "string" },
          "quantization": { "type": "string" },
          "languages": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
          "license": { "type": "string" },
          "min_ram_mb": { "type": "integer", "minimum": 64 },
          "artifacts": {
            "type": "array",
            "minItems": 1,
            "items": {
              "type": "object",
              "required": ["filename", "url", "size_bytes", "sha256", "unpack_zip"],
              "properties": {
                "filename": { "type": "string" },
                "url": { "type": "string", "format": "uri", "pattern": "^https://" },
                "size_bytes": { "type": "integer", "minimum": 1 },
                "sha256": { "type": "string", "pattern": "^[a-f0-9]{64}$" },
                "unpack_zip": { "type": "boolean" }
              }
            }
          }
        }
      }
    }
  }
}
```

---

## 9. Checklist de Testes, Riscos, Limitações e Gatilhos de Revisão

### 9.1 Plano de Testes e Critérios de Aceite
- **Auditoria da Fronteira Hexagonal (CI):**
  - [ ] `cargo test -p 'kage-core-*'` compila e passa 100% dos testes sem `crates/modules/*`, Tauri ou Swift GUI.
  - [ ] `cargo tree -p kage-core-router` confirma ausência de `rusqlite`, `reqwest`, `tauri` e `kage-mod-*`.
  - [ ] `otool -L target/debug/kage-core` (macOS) confirma ausência de linkagem com `AppKit` e `EventKit` no binário Core CLI.
- **Testes Unitários do Router (`kage-core-router`):**
  - [ ] Invariante `AirGappedLocalOnly`: mock de `CloudApi` entra em `panic!` se invocado; verificar zero chamadas mesmo quando locais retornam `Transient`.
  - [ ] Taxonomia HTTP: `400/413/422` retorna `NonRetryable` sem failover e sem incrementar `consecutive_failures`; `401/402/403` abre circuito imediatamente; `429` respeita `Retry-After` vs failover; `5xx`/timeout executa backoff exponencial com jitter limitado ao deadline.
  - [ ] `HalfOpen` concurrency: 10 requisições simultâneas após `cooldown` liberam exatamente 1 sonda; demais avançam ao próximo candidato sem bloquear.
  - [ ] `InMemoryJobQueue`: teste de idempotência (`idempotency_key` duplicada não gera job duplo) e expiração de `lease_until` simulando crash.
- **Testes de Apple Speech (`KageMacSpeech` + `kage-core-stt`):**
  - [ ] Teste de seleção de backend (`SpeechAnalyzer` em macOS 26+ vs `SFSpeechRecognizer` em macOS 14–15).
  - [ ] Teste de `supports_language` para locale suportado, não suportado e asset não instalado offline.
  - [ ] Teste de *Sliding Re-sessioning* com áudio sintético de 120s verificando transição suave entre 45s–50s e ausência de duplicação de tokens na emenda de 1,5s.
- **Testes de Workers & Modelos (`kage-worker-stt` + `ModelManager`):**
  - [ ] Teste de *Idle Shutdown*: spawn -> transcrição -> espera `idle_shutdown_secs` -> verificar encerramento do PID e devolução de memória.
  - [ ] Teste de *Chaos / Crash Isolation*: enviar `SIGKILL` ao worker durante transcrição -> verificar que áudio bruto e pipeline do Core continuam íntegros e Router faz failover/respawn limpo.
  - [ ] Teste do `ModelManager`: adulterar 1 byte no arquivo baixado -> verificar rejeição por `ChecksumMismatch` e remoção automática do `.staging/`.
- **Testes de Diarização (`kage-core-diarization` + `kage-core-storage`):**
  - [ ] Separação física `LocalMic` -> `"Você"` vs `SystemAudio` -> clustering de 2 vozes distintas em amostra sintética.
  - [ ] Persistência e match de `VoiceprintProfile` entre duas sessões simuladas + atualização EMA preservando norma L2 = 1.0 e respeitando `is_locked = true`.

### 9.2 Matriz de Riscos e Mitigações

| Risco | Severidade | Mitigação Técnica |
| :--- | :--- | :--- |
| **macOS 26 `SpeechAnalyzer` sem modelo do idioma baixado offline** | Alta | `kage_speech_check_locale` distingue `Ready` de `NeedsDownload`; Router pula automaticamente para `whisper_local` / `parakeet_local` sem falha perceptível. |
| **Contenção de RAM/VRAM em Macs de 8–16 GB (Whisper + Pyannote + LLM simultâneos)** | Alta | Workers efêmeros separados com `idle_shutdown_secs` curto; na finalização da reunião, `kage-worker-stt` descarrega antes de `kage-mod-summarizer` subir LLM local. |
| **Alucinações repetitivas do Whisper em silêncio/música de espera** | Média | Silero VAD obrigatório pré-STT (`no_speech_ms`, `min_speech_ms = 250ms`) + `condition_on_previous_text = false` + `no_speech_thold = 0.60`. |
| **Vazamento de áudio das caixas de som para o microfone (sem fone)** | Média | Gate de energia relativo (`mic_rms` vs `system_rms`) em `kage-core-diarization` + preferência de Voice Processing no `AVAudioEngine` (RFC 01). |
| **Falso positivo de voiceprint com participantes parecidos** | Média | Histerese em dois patamares (`0.78` auto vs `0.65` sugestão), piso bruto mínimo `0.62` antes do bônus de calendário e confirmação humana explícita para novos perfis. |
| **Exposição acidental de API keys em arquivos de configuração** | Alta | Schema exige prefixo `keychain://` ou `env://`; validação rejeita chaves literais no `router.toml`. |

### 9.3 Limitações Conhecidas e Gatilhos de Revisão
- **Limitações Atuais:**
  - `SFSpeechRecognizer` (macOS 14–15) não suporta todos os idiomas com `requiresOnDeviceRecognition = true`; nesses locales, o Router direcionará automaticamente para Whisper local ou cloud (conforme `PrivacyProfile`).
  - Modelos Parakeet TDT têm cobertura de idiomas menor que Whisper Large V3 Turbo, especialmente fora de inglês e principais idiomas europeus; o manifesto de capacidades controla essa elegibilidade.
  - Diarização multi-falante no `SystemAudio` durante trechos curtos (< 1s) ou fala simultânea pesada (*overlap*) possui acurácia inerentemente menor do que turnos limpos e será sinalizada com `is_overlapped = true`.
- **Gatilhos de Revisão desta RFC:**
  1. Atualizações do SDK do macOS 26 (Speech framework) alterando assinaturas públicas de `SpeechAnalyzer`/`SpeechTranscriber` ou adicionando diarização nativa oficial da Apple.
  2. Mudança de licença ou depreciação de modelos ONNX do ecossistema `pyannote` / WeSpeaker.
  3. Consolidação com RFC 03 (`kage-mod-voice-studio`) e RFC 04 (`kage-core-storage`) durante o passo consolidator (RFC 07), antes de mover o status para `Accepted` e emitir o ADR correspondente.

### 9.4 Registro de Revisão e Decisão

| Revisor / Papel | Ponto Levantado | Resposta do Autor | Estado |
| :--- | :--- | :--- | :--- |
| *A preencher na revisão arquitetural* | — | — | Pendente |
