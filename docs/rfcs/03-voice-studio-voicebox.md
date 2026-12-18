# RFC 03 — Voice Studio (`kage-mod-voice-studio`), Ditado Global (`kage-mod-dictation`) e Gateway MCP/OpenAI (`kage-mod-mcp`)

> [!IMPORTANT]
> **Precedência (2026-12-06):** em qualquer divergência, prevalecem a [RFC 07 — Master Blueprint](07-master-blueprint.md) (decisões §1.2, §6.1, §6.1.2 e desvios §6.1.1) e os ADRs [0004](../adrs/0004-cli-split-and-swiftpm-partitioning.md)–[0008](../adrs/0008-hybrid-calendar-integration.md). Os achados desta RFC e a errata pendente estão em [`validation-and-improvements.md`](validation-and-improvements.md). Atenção: os números de ADR propostos aqui (ex.: `ADR-0004`) já pertencem a outras decisões.

- **Status:** Draft
- **Data:** 2026-12-04
- **Crates / Componentes:** `kage-mod-voice-studio`, `kage-mod-dictation`, `kage-mod-mcp` (consumindo `kage-core-audio`, `kage-core-vad`, `kage-core-stt`, `kage-core-router`, `kage-core-storage`, `kage-core-bus`; integrando via portas desacopladas com `kage-mod-summarizer` e `apps/desktop`)
- **Especificação de Origem:** [`03-voice-studio-voicebox.prompt.md`](./03-voice-studio-voicebox.prompt.md)
- **ADRs Relacionados:** [`ADR-0001`](../adrs/0001-rust-tauri-hexagonal-core.md), [`ADR-0002`](../adrs/0002-macos-core-audio-tap-and-stealth.md), [`ADR-0003`](../adrs/0003-self-signed-local-codesign-tcc.md) *(futura `ADR-0004` prevista após aceitação desta RFC)*
- **Documento Mestre:** [`00-master-architecture-report.md`](../architecture/00-master-architecture-report.md)
- **Diagrama Arquitetural Editável:** Pendente de criação após aprovação da direção técnica *(representações Mermaid canônicas embutidas nesta RFC)*

---

## 1. Contexto, Decisão e Fronteira Hexagonal

### 1.1 Declaração da Decisão
O `kage-koe` (影声) é um aplicativo desktop **local-first, zero-bot e stealth** construído em Rust + Tauri v2 (prioridade macOS 14.2+, com portabilidade para Windows e Linux). Conforme estabelecido no [Relatório Mestre de Arquitetura](../architecture/00-master-architecture-report.md) e na especificação [`03-voice-studio-voicebox.prompt.md`](./03-voice-studio-voicebox.prompt.md), o sistema precisa incorporar capacidades completas de **Voice Studio** inspiradas no projeto MIT [`jamiepine/voicebox`](https://github.com/jamiepine/voicebox) — clonagem *zero-shot* (~10s), *Voice Design* por prompt textual, múltiplos motores TTS (Qwen3-TTS, Kokoro, Chatterbox, OmniVoice, HumeAI TADA) e editor timeline multi-track para histórias/audiobooks/podcasts executivos (MP3/M4B) — além de **Ditado Global por atalho** (`kage-mod-dictation`) e **Gateway Local OpenAI-compatível + Servidor MCP** (`kage-mod-mcp`).

**Decisão a tomar:** como integrar runtimes pesados de síntese neural (Python + MLX/PyTorch/CUDA, múltiplos gigabytes de pesos) e recursos interativos de áudio/texto **sem**:
1. violar a fronteira hexagonal do Anel Interno (`crates/core/*`);
2. engordar o binário base Tauri v2 (~15–25 MB) ou quebrar o modo portátil (`portable.mode` / `KAGE_KOE_DATA_DIR`);
3. exigir privilégios de administrador ou Python pré-instalado no sistema operacional do usuário;
4. reter gigabytes de RAM/VRAM quando o Voice Studio não estiver em uso.

### 1.2 Drivers de Decisão e Restrições Invioláveis

| Driver / Restrição | Fonte Canônica | Impacto Arquitetural Direto |
| :--- | :--- | :--- |
| **Fronteira Hexagonal do Core** | `AGENTS.md` §2, `ADR-0001` | Nenhuma crate em `crates/core/*` pode depender de `kage-mod-voice-studio`, `kage-mod-dictation`, `kage-mod-mcp`, Tauri, Python, ou encoders MP3/M4B. `cargo test -p 'kage-core-*'` deve compilar e passar isoladamente. |
| **Falha Isolada (Blast Radius Zero)** | `AGENTS.md` §2 | Crash, OOM, erro de instalação do sidecar Python ou indisponibilidade de TTS/MCP/Ditado nunca pode interromper gravação ou transcrição ativa de reuniões no Core. |
| **Isolamento de Memória (RAM/VRAM)** | `AGENTS.md` §3, lição *clean-room* do Biscotti | Modelos pesados (0.6B–1.7B+ TTS) executam fora do processo da UI/Core em worker/sidecar encerrável por ociosidade (`sidecar_idle_shutdown_minutes` em `config/kage-koe.example.toml`). |
| **Binário Base Enxuto e Portabilidade** | `kage-core-storage`, `00-master-architecture-report.md` §8.2 | Modo portátil (`portable.mode` ou `KAGE_KOE_DATA_DIR`) obriga que runtimes baixados, caches e modelos vivam sob `WorkspacePaths::system_dir` (`<root_dir>/_system/`) e projetos sob `WorkspacePaths::stories_dir` (`<root_dir>/stories/`). |
| **Stealth e Foco no Ditado** | `ADR-0002`, `ADR-0003` | O overlay de status de `kage-mod-dictation` usa `NSPanel` não-ativável (`NSWindow.sharingType = .none` no macOS) / `WDA_EXCLUDEFROMCAPTURE` (Windows) para não roubar foco nem vazar em compartilhamento de tela; permissões TCC persistem via assinatura local *self-signed*. |
| **Privacidade Determinística** | `kage-core-router` (`PrivacyProfile`) | Quando `PrivacyProfile::AirGappedLocalOnly` estiver ativo, `RemoteOrCloudApi` não pode emitir nenhuma chamada de rede externa (nem mesmo para servidor remoto fora do host local, salvo liberação explícita de LAN confiável). |
| **Licenciamento** | `AGENTS.md` §3 | `Voicebox`, `Humla`, `Anarlog` (app) e `Meetily` (Community) são MIT; `Biscotti` é PolyForm Perimeter 1.0.1 (apenas inspiração *clean-room* de isolamento de memória). Licenças individuais de pesos TTS externos são verificadas antes do download sob demanda. |

### 1.3 Fronteira Hexagonal e Grafo de Dependências Permitido

```mermaid
flowchart TD
    subgraph CoreRing ["Anel Interno - Core Reutilizavel (crates/core/*)"]
        CB["kage-core-bus (EventBus, CoreEvent, CaptureMode)"]
        CA["kage-core-audio (CaptureConfig, AudioFrame, MicOnly)"]
        CV["kage-core-vad (VoiceActivityDetector, Silero ONNX)"]
        CR["kage-core-router (PrivacyProfile, CircuitBreaker, ProviderFailure)"]
        CS["kage-core-stt (SttProvider, SttRequest)"]
        CST["kage-core-storage (WorkspacePaths, stories_dir, SQLite FTS5)"]
        CA --> CV --> CS
        CS --> CR
        CA --> CST
        CS --> CST
        CST --> CB
    end

    subgraph OuterRing ["Anel Externo - Modulos Consumidores (crates/modules/* & apps/desktop)"]
        VS["kage-mod-voice-studio (VoiceSynthesisClient, Timeline, Mixer)"]
        DC["kage-mod-dictation (DictationConfig, Global Hotkey, Paste)"]
        MCP["kage-mod-mcp (LocalApiConfig, OpenAI HTTP + rmcp Server)"]
        SUM["kage-mod-summarizer (SummarizerEngine, MiniJinja)"]
        APP["apps/desktop (Tauri v2 Shell, UI Timeline, Menu Bar)"]
    end

    subgraph ExternalRuntimes ["Processos Isolados e Integracoes Externas"]
        UV["Sidecar Voicebox uv (FastAPI + MLX/CUDA/CPU)"]
        LAN["Instancia Voicebox LAN ou Cloud TTS API"]
        AG["Agentes Externos (Antigravity, Claude, Cursor)"]
    end

    VS --> CS
    VS --> CA
    VS --> CV
    VS --> CR
    VS --> CST
    VS --> CB
    VS -. "Porta PodcastScriptGenerator" .-> SUM
    VS <--> UV
    VS <--> LAN

    DC --> CA
    DC --> CV
    DC --> CS
    DC --> CR
    DC --> CB

    MCP --> CST
    MCP --> CB
    MCP --> VS
    MCP --> SUM
    AG <--> MCP

    APP --> VS
    APP --> DC
    APP --> MCP
    APP --> CB
    APP --> CST
```

**Auditoria de Acoplamento de Crates (`Cargo.toml` alvo):**
- `kage-core-*`: **zero** alteração de dependências em direção a `kage-mod-*`. Todas as integrações usam contratos já existentes (`CaptureMode::MicOnly`, `SttProvider`, `VoiceActivityDetector`, `CircuitBreaker`, `PrivacyProfile`, `WorkspacePaths::stories_dir`, `CoreEvent`).
- `kage-mod-voice-studio`: pode depender de `kage-core-audio`, `kage-core-vad`, `kage-core-stt`, `kage-core-router`, `kage-core-storage` e `kage-core-bus`. Para gerar roteiros de podcast a partir de `summary.md`, `kage-mod-voice-studio` define uma trait de porta própria (`PodcastScriptGenerator`), implementada por um adaptador fino em `apps/desktop` (ou crate de composição) usando `kage_mod_summarizer::SummarizerEngine` — mantendo os módulos irmãos desacoplados entre si.
- `kage-mod-dictation`: depende exclusivamente de `kage-core-audio`, `kage-core-vad`, `kage-core-stt`, `kage-core-router` e `kage-core-bus` (+ crates de clipboard/hotkey/input sintético por SO). Não depende de `kage-core-storage` nem de `kage-mod-voice-studio`.
- `kage-mod-mcp`: atua como adaptador de borda de entrada (*driving adapter*) do Anel Externo, agregando `kage-core-storage`, `kage-core-bus`, `kage-mod-summarizer` e `kage-mod-voice-studio` sobre `axum` + `rmcp`.

---

## 2. Comparação de Alternativas Arquiteturais

### 2.1 Descrição das Alternativas Consideradas

1. **Status Quo / Baseline A — Monolito Python Embarcado no App Desktop:**
   Empacotar interpretador Python + `torch`/`mlx` + FastAPI + pesos de modelos TTS diretamente dentro do bundle do aplicativo (`KageKoe.app/Contents/Resources` ou instalador Windows/Linux), iniciando o servidor Python automaticamente junto com o processo Tauri.
2. **Alternativa B — TTS Embutido Minimalista + Cloud-Only (Sem Sidecar Local de Clonagem):**
   Embutir apenas um motor leve em Rust/ONNX (`kokoro-onnx`) para leitura simples e delegar obrigatoriamente clonagem de voz, *Voice Design* e idiomas extras (como PT-BR expressivo) para APIs comerciais externas (ElevenLabs, OpenAI TTS, Cartesia) via `kage-core-router`.
3. **Alternativa C (Recomendada) — Arquitetura Plugável em 3 Camadas (`VoiceEngineTier`) com Sidecar `uv` Sob Demanda:**
   - **Camada A (`EmbeddedOnnx`):** TTS leve e imediato em Rust puro (`ort` + `kokoro-onnx` / `sherpa-onnx`), zero Python, utilizável no modo portátil sem downloads pesados.
   - **Camada B (`LocalVoiceboxSidecar`):** ambiente Python gerenciado exclusivamente por `uv` standalone em `<root_dir>/_system/runtimes/voice-studio/`, baixado e ativado apenas quando o usuário habilita o Voice Studio, com seleção automática de backend (MLX / CUDA / ROCm / CPU), handshake por loopback autenticado e auto-shutdown por ociosidade.
   - **Camada C (`RemoteOrCloudApi`):** bridge opcional para instância Voicebox remota na LAN ou APIs cloud via `kage-core-router`, bloqueada automaticamente sob `PrivacyProfile::AirGappedLocalOnly`.

### 2.2 Matriz Comparativa Completa

| Critério | Baseline A (Monolito Python Embarcado) | Alternativa B (ONNX Mínimo + Cloud-Only) | Alternativa C (3 Camadas + Sidecar `uv` Sob Demanda) |
| :--- | :--- | :--- | :--- |
| **Arquitetura** | Acoplamento forte UI + runtime Python + pesos no bundle. | Hexagonal simples; sem runtime Python local. | Hexagonal em camadas (`VoiceEngineTier`) com isolamento de processo e failover. |
| **Tamanho do Binário e Entrega** | ~1.5 GB a 8+ GB no instalador; builds lentos e frágeis para `codesign` macOS. | ~15–25 MB base (+80–300 MB modelo ONNX). | ~15–25 MB base. Pesos ONNX (~80–300 MB) e runtime `uv` (~2–15 GB com modelos) baixados apenas sob demanda. |
| **Portabilidade (`portable.mode`)** | Praticamente inviável em pendrive/SSD com assinaturas multiplataforma. | Excelente; depende de rede para clonagem. | Alta: `EmbeddedOnnx` roda *out-of-the-box*; `uv` instala Python + `.venv` dentro de `_system/runtimes/voice-studio/` sem admin. |
| **Custo Financeiro** | $0 de API, alto custo de disco/CI. | Custo recorrente alto por caractere em APIs como ElevenLabs; sem uso offline para clonagem. | $0 para `EmbeddedOnnx` e `LocalVoiceboxSidecar`; custo cloud opcional apenas se o usuário configurar BYOK. |
| **Performance, RAM e VRAM** | Ocupa 2–8 GB de RAM/VRAM constantemente se mantido quente; concorrência com Whisper/LLM. | Baixíssima RAM (~250 MB) no ONNX; latência de rede na nuvem. | `EmbeddedOnnx` (~150–400 MB RAM, RTF < 0.3); sidecar sob demanda libera 100% da RAM/VRAM após idle timeout. |
| **Segurança e Privacidade** | Local-first, porém superfície de pacotes Python sempre exposta no bundle assinado. | Vazamento obrigatório de áudio biométrico/voz do usuário para provedores externos ao clonar. | 100% `AirGappedLocalOnly` suportado inclusive para clonagem e Voice Design; token loopback efêmero no sidecar. |
| **Operação e Lifecycle** | Bugs de `pip`/dylib quebram o startup do aplicativo principal e invalidam TCC se alterarem o `.app`. | Simples, mas sem controle sobre depreciação/cota de APIs externas para clonagem. | `SidecarSupervisor` monitora saúde, porta dinâmica, prevenção de órfãos e `idle_shutdown`; zero impacto no `.app` assinado. |
| **Migração e Evolução** | Exige redistribuir o app inteiro para atualizar `torch`/`mlx-audio`/modelos. | Troca de provedor via Router, limitado ao catálogo de APIs. | Atualiza apenas `pyproject.toml`/`uv.lock` em `_system/runtimes/voice-studio/` sem recompilar Rust nem quebrar TCC. |
| **Rollback e Teardown** | Desinstalação total do aplicativo. | Remoção de arquivo ONNX em `_system/models/`. | Remoção atômica da pasta `_system/runtimes/voice-studio/` devolve todo o espaço sem tocar em `recordings/` ou `stories/`. |
| **Ownership** | Time único misturado (Rust + Python + macOS codesign). | Rust Core + Router. | `kage-mod-voice-studio` gerencia Rust/ONNX + supervisor/contrato do sidecar; Core permanece intocado. |

### 2.3 Veredito Arquitetural
Adota-se a **Alternativa C** porque é a única opção que concilia simultaneamente:
- preservação da assinatura *self-signed* permanente do `KageKoe.app` (`ADR-0003`: alterar `.venv` dentro de `_system/` fora do `.app` nunca invalida permissões TCC);
- suporte completo às engines do `voicebox` (Qwen3-TTS, Kokoro, Chatterbox, OmniVoice, TADA) e clonagem *zero-shot* offline;
- modo portátil e binário enxuto para quem utiliza apenas captura/transcrição/resumo ou ditado.

---

## 3. Especificação Técnica Detalhada

### 3.1 Arquitetura em 3 Camadas Plugáveis (`VoiceEngineTier`)

Todos os consumidores (`apps/desktop`, `kage-mod-mcp`, CLI) interagem com uma fachada única de síntese (`VoiceStudioRouter`), que implementa `VoiceSynthesisClient` e seleciona a camada apropriada conforme `VoiceProfile.engine_tier`, política de privacidade (`PrivacyProfile`) e disponibilidade do runtime.

#### Camada A — `EmbeddedOnnx` (Rust Puro + `ort`, Zero Python)
- **Objetivo:** fornecer síntese local imediata com pegada mínima de memória e zero dependência de Python.
- **Stack Técnica:** crate `ort` (ONNX Runtime bindings para Rust) carregando `kokoro-onnx` (ex.: Kokoro-82M int8/fp16 ONNX, ~80–330 MB dependendo da quantização e conjunto de *voice packs*) ou modelos VITS/Piper via `sherpa-onnx` como extensão futura.
- **Aceleração:** Execution Provider configurado por plataforma (`CoreMLExecutionProvider` opcional com fallback CPU no macOS, `DirectML` / CPU no Windows, CPU AVX2/NEON no Linux). Para modelos de 82M parâmetros, inferência em CPU Apple Silicon ou x86_64 moderno já atinge fator tempo real (`RTF`) entre `0.08` e `0.30` sem competir por VRAM da GPU.
- **Armazenamento de Pesos:** `<root_dir>/_system/models/tts/kokoro-onnx/` contendo `model.onnx`, `voices.bin` (ou `.npz`/`.json` indexado) e `manifest.sha256` validado antes de criar a `ort::Session`.
- **Gestão de Memória:** a sessão `ort` é mantida atrás de um `RwLock<Option<LoadedOnnxEngine>>` com timestamp de último uso e descarregada automaticamente após ociosidade (default 5 minutos) ou sob pressão de memória sinalizada antes de subir STT/LLM local.
- **Limitações Explícitas da Camada A:** não executa clonagem *zero-shot* a partir de clipe de 10s nem *Voice Design* por texto livre; restringe-se ao catálogo de vozes pré-empacotadas do modelo ONNX e aos idiomas suportados pelo grafo carregado.

#### Camada B — `LocalVoiceboxSidecar` (`uv` Isolado + FastAPI + Lifecycle Supervisor)
- **Objetivo:** entregar a paridade funcional do `jamiepine/voicebox` — clonagem *zero-shot* (~10s), *Voice Design* por descrição textual, multi-engine (`Qwen3-TTS`, `Kokoro`, `Chatterbox`, `OmniVoice`, `HumeAI TADA`) e expressividade multilíngue — com isolamento estrito de processo.
- **Layout Isolado em Disco (Zero Admin, Zero Poluição Global):**

```text
<WorkspacePaths.system_dir>/
├── runtimes/
│   └── voice-studio/
│       ├── bin/
│       │   └── uv                    # Binário standalone verificado por SHA-256
│       ├── python/                   # CPython gerenciado por UV_PYTHON_INSTALL_DIR
│       ├── server/                   # Código FastAPI enxuto (adapters Qwen3/Kokoro/Chatterbox/OmniVoice/TADA)
│       │   ├── pyproject.toml
│       │   ├── uv.lock
│       │   └── app/
│       ├── .venv/                    # Dependências isoladas (mlx | cu124 | rocm | cpu)
│       └── runtime.json              # Hardware detectado, versão do lockfile, backend ativo
└── models/
    └── tts/
        ├── kokoro-onnx/              # Camada A (EmbeddedOnnx)
        ├── qwen3-tts-0.6b-base/      # Camada B
        ├── qwen3-tts-1.7b-voicedesign/
        ├── chatterbox-multilingual/
        ├── omnivoice/
        └── hume-tada/
```

- **Supervisor de Ciclo de Vida em Rust (`SidecarSupervisor`):**
  1. **Resolução de Porta & Segurança:** por padrão, o supervisor passa `--host 127.0.0.1 --port 0` para o servidor escolher uma porta efêmera livre (ou utiliza a porta explícita configurada em `[voice_studio].sidecar_url` de [`config/kage-koe.example.toml`](../../config/kage-koe.example.toml), ex.: `127.0.0.1:17493`, validando que o host seja loopback). Gera um segredo aleatório de 32 bytes (`KAGE_SIDECAR_TOKEN`) injetado exclusivamente via variável de ambiente do subprocesso filho (nunca via argumentos de linha de comando visíveis em `ps`).
  2. **Handshake Determinístico (`stdout` JSON):** o worker Python só emite a linha JSON `{"event":"listening","host":"127.0.0.1","port":<u16>,"pid":<u32>,"backend":"mlx"}` depois que o socket `uvicorn` está bindado. O supervisor aguarda até `startup_timeout_secs` (default `30s`) e confirma via `GET /health` com header `X-Kage-Sidecar-Token`.
  3. **Proteção contra Processos Órfãos:** o supervisor mantém o pipe `stdin` aberto para o filho e envia *keepalive* leve; no lado Python, uma task assíncrona monitora EOF no `stdin` (ou mudança de PPID para `1`) e dispara shutdown imediato caso o processo Rust seja encerrado abruptamente.
  4. **Controle de Concorrência & VRAM (`ActiveLease`):** cada chamada de síntese/clonagem adquire um *lease* (`AtomicUsize` + `Mutex` de fila de jobs GPU). Enquanto houver `active_leases > 0`, o timer de ociosidade é suspenso. Modelos pesados são mantidos em cache LRU de tamanho 1 na GPU do sidecar (trocar de Qwen3-TTS para Chatterbox descarrega o anterior com `gc.collect()` + `mlx.core.clear_cache()` / `torch.cuda.empty_cache()` antes de carregar o próximo).
  5. **Auto-Shutdown por Ociosidade:** configurado por `sidecar_idle_shutdown_minutes` (default `15` min no TOML; configurável até `1` min em máquinas com 16 GB RAM). Ao atingir o tempo ocioso:
     - supervisor transita estado para `Stopping` → chama `POST /internal/unload` → envia `SIGTERM` → aguarda até `5s` → aplica `SIGKILL` se necessário → retorna 100% da RAM/VRAM ao SO.
  6. **Separação de Portas (Interna vs. Pública Local):** o sidecar interno sobe sob demanda em loopback efêmero (`127.0.0.1:0` ou `sidecar_url = "127.0.0.1:17493"`) acessível **apenas** por `kage-mod-voice-studio` via `X-Kage-Sidecar-Token`; já a API consumida por agentes e scripts externos é exposta em `127.0.0.1:17495` (`LocalApiConfig`) pelo módulo `kage-mod-mcp`.

```mermaid
stateDiagram-v2
    [*] --> NotInstalled
    NotInstalled --> Installing : "user_clicks_enable_runtime"
    Installing --> Stopped : "uv_sync_and_checksum_ok"
    Installing --> Faulted : "download_or_sha256_failed"
    Stopped --> Starting : "synthesis_or_warmup_requested"
    Starting --> Ready : "stdout_handshake_and_health_ok"
    Starting --> Faulted : "startup_timeout_or_crash"
    Ready --> Synthesizing : "acquire_active_lease"
    Synthesizing --> Ready : "release_active_lease"
    Ready --> Stopping : "idle_timeout_or_explicit_unload"
    Stopping --> Stopped : "sigterm_clean_exit"
    Faulted --> Stopping : "cleanup_process"
    Faulted --> Installing : "repair_runtime"
```

#### Camada C — `RemoteOrCloudApi` (Bridge LAN Voicebox / Cloud TTS via `kage-core-router`)
- **Sub-modo C1 — Bridge para Instância Voicebox Remota (LAN / Tailscale):**
  - Permite que um MacBook fino (8–16 GB RAM) envie requisições de clonagem/Voice Design para uma estação com GPU dedicada ou Mac Studio na mesma rede local, usando exatamente o mesmo contrato HTTP (`/v1/audio/speech`, `/v1/profiles/clone`, `/v1/profiles/design`) com `Authorization: Bearer <token>` armazenado no cofre do SO (`keyring`).
- **Sub-modo C2 — Provedores Cloud BYOK:**
  - Adaptadores para OpenAI TTS (`tts-1`, `gpt-4o-mini-tts`), ElevenLabs, Google Gemini TTS e Cartesia.
  - **Restrição Biometric/Voice-Cloning:** vozes clonadas localmente nunca são reenviadas ou re-clonadas silenciosamente em API cloud. Se um `VoiceProfile` exigir voz clonada local (`LocalVoiceboxSidecar`) e este estiver indisponível, o fallback para `RemoteOrCloudApi` cloud ou `EmbeddedOnnx` só ocorre se o chamador marcar `allow_fallback_generic_voice = true` na requisição; caso contrário, falha explicitamente com `VoiceStudioError::RuntimeUnavailable`.
- **Governança pelo `kage-core-router`:**
  - Verifica `PrivacyProfile` antes de qualquer I/O: sob `PrivacyProfile::AirGappedLocalOnly`, provedores cloud e bridges remotos são rejeitados imediatamente antes da abertura de socket.
  - Reutiliza `kage_core_router::CircuitBreaker` e `ProviderFailure` (`RateLimited`, `AuthOrQuota`, `Transient`, `InvalidRequest`) com a mesma semântica do Core: erros `401/402/403/429/5xx/Timeout` abrem circuito / acionam failover; `400 Bad Request` nunca realiza failover cego.

---

### 3.2 Integração Limpa com o Core (`kage-core-*`)

#### 3.2.1 Clonagem *Zero-Shot* (~10s) Reutilizando `kage-core-audio` + `kage-core-vad` + `kage-core-stt`
Modelos *zero-shot* como `Qwen3-TTS Base` e `Chatterbox` atingem máxima fidelidade quando recebem **áudio de referência limpo (6s–15s)** pareado com a **transcrição exata do áudio de referência**. O `kage-mod-voice-studio` evita duplicar captura ou transcrição reutilizando integralmente o Core:

1. **Captura:** `apps/desktop` ou `kage-mod-voice-studio` solicita captura ao `kage-core-audio` usando `CaptureConfig { mode: CaptureMode::MicOnly, sample_rate_hz: 24_000, silence_tcc_watchdog_ms: 2_000, target_process_pids: vec![] }` (ou aceita arquivo `.wav`/`.opus`/recorte de uma gravação de reunião existente em `WorkspacePaths::recordings_dir`).
2. **Qualidade & Silêncio:**
   - Verifica `is_absolute_silence(&samples)` (`kage-core-audio`) nos primeiros 2s para detectar bloqueio TCC silencioso no macOS.
   - Reamostra uma cópia em memória para `16_000 Hz` mono e passa pelo `VoiceActivityDetector` (`kage-core-vad`, Silero ONNX) para: (a) calcular segundos líquidos de fala (`speech_duration_ms`, exigindo mínimo `3_000 ms` e recomendando `6_000–15_000 ms`), (b) recortar silêncio inicial/final, e (c) alertar sobre clipagem (`peak >= 0.99`) ou baixa relação fala/ruído.
3. **Persistência da Amostra Original:** salva o áudio normalizado em WAV PCM lossless (mono, 24 kHz ou taxa nativa até 48 kHz) dentro de `<root_dir>/_system/voiceprints/profiles/<profile_uuid>/reference.wav` antes de acionar qualquer modelo.
4. **Auto-Transcrição via Core STT:** constrói `SttRequest` com os samples 16 kHz mono, `channel: AudioChannelSource::LocalMic`, `language_hint` e invoca o `SttProvider` ativo do Core (Apple `SpeechAnalyzer`, Whisper local ou provedor permitido pelo `PrivacyProfile`).
5. **Revisão e Registro do Perfil:** o texto retornado em `Vec<TranscriptSegment>` preenche `reference_transcript` no formulário de confirmação do usuário (permitindo corrigir nomes próprios), persistindo o `VoiceProfile` e opcionalmente enviando a referência ao sidecar (`POST /v1/profiles/clone`) para pré-computar/validar embeddings.

```mermaid
sequenceDiagram
    participant UI as "UI ou CLI (kage-mod-voice-studio)"
    participant Audio as "kage-core-audio (MicOnly)"
    participant VAD as "kage-core-vad (Silero)"
    participant STT as "kage-core-stt (SttProvider)"
    participant Sidecar as "LocalVoiceboxSidecar (uv)"

    UI->>Audio: start(CaptureMode::MicOnly)
    Audio-->>UI: AudioFrame stream (~10s)
    UI->>Audio: stop() + check is_absolute_silence
    UI->>VAD: process_frame(16kHz mono)
    VAD-->>UI: speech_ms e trim bounds
    UI->>STT: transcribe(SttRequest 16kHz)
    STT-->>UI: TranscriptSegment[] -> reference_transcript
    Note over UI: Salva reference.wav em _system/voiceprints/profiles/uuid/
    UI->>Sidecar: POST /v1/profiles/clone (audio + reference_transcript)
    Sidecar-->>UI: profile_ready + embedding_cache_id
```

#### 3.2.2 Fluxo "Meeting-to-Podcast" (Consumindo `summary.md` via `kage-core-storage` e `kage-core-bus`)
O fluxo transforma automaticamente (ou sob demanda) o resumo Markdown de uma reunião — ou um consolidado semanal — em um episódio narrado com 1 ou 2 apresentadores:

1. **Disparo Desacoplado:**
   - **Automático (opcional por regra):** ouvinte assina `CoreEvent::SessionCompleted { session_id, session_dir, .. }` no `EventBus` (`kage-core-bus`) ou reage após a geração de `summary.md` pelo `kage-mod-summarizer`.
   - **Sob Demanda (UI/CLI/MCP):** recebe `session_id` (ou lista de `session_id`s), consulta o índice de `kage-core-storage` e lê `<session_dir>/summary.md` + `metadata.json` (e citações opcionais de `transcript.json`).
2. **Geração de Roteiro via Porta (`PodcastScriptGenerator`):**
   - `kage-mod-voice-studio` define a trait `PodcastScriptGenerator` com entrada `PodcastScriptRequest { title, attendees, summary_markdown, style: PodcastStyle (SoloBriefing | TwoHostDialogue), target_duration_minutes, language, speaker_a_name, speaker_b_name }`.
   - O adaptador em `apps/desktop` (ou camada de composição) implementa essa trait chamando `kage_mod_summarizer::SummarizerEngine::summarize` com `template_id = "podcast_dialogue"` (ou `"podcast_solo"`), garantindo que o LLM use o mesmo `Model Router` e `PrivacyProfile` do sistema.
3. **Materialização em `StoryProject`:**
   - O roteiro estruturado é convertido em faixas `StoryTrack` + segmentos `StoryTrackSegment` (mapeando `speaker_a` → `voice_profile_a` e `speaker_b` → `voice_profile_b`, inserindo capítulos por tópico da ata e trilha de abertura/encerramento opcional) e gravado em `<root_dir>/stories/<slug>/project.json`.
4. **Render em Background sem Bloquear o Core:**
   - Executa síntese dos segmentos em fila com concorrência máxima `1` na GPU local (ou paralela em `EmbeddedOnnx`/Cloud), mixa em Rust e grava `output.m4b` / `output.mp3` em `<root_dir>/stories/<slug>/`, publicando progresso via canal próprio do módulo para a UI.

```mermaid
sequenceDiagram
    participant Bus as "kage-core-bus (EventBus)"
    participant Storage as "kage-core-storage (Filesystem + SQLite)"
    participant Sum as "kage-mod-summarizer (SummarizerEngine)"
    participant Studio as "kage-mod-voice-studio (StoryPipeline)"
    participant Synth as "VoiceSynthesisClient (Tier A/B/C)"

    Bus-->>Studio: CoreEvent::SessionCompleted (opcional auto)
    Studio->>Storage: read summary.md + metadata.json
    Storage-->>Studio: Markdown + attendees + title
    Studio->>Sum: generate_podcast_script(template: podcast_dialogue)
    Sum-->>Studio: Roteiro estruturado (Host A, Host B, capitulos)
    Studio->>Storage: write stories/slug/project.json
    loop Para cada StoryTrackSegment
        Studio->>Synth: synthesize_to_file(profile, text, clip_wav)
        Synth-->>Studio: clips/seg_hash.wav
    end
    Studio->>Studio: mix (symphonia + rubato + ducking + LUFS) -> output.m4b
```

#### 3.2.3 Ditado Global (`kage-mod-dictation`) Reutilizando `kage-core-audio` + `kage-core-vad` + `kage-core-stt`
O módulo `kage-mod-dictation` transforma o mesmo motor STT de reuniões em um ditado universal em qualquer campo de texto do sistema operacional:

- **Contrato de Captura Existente:** chama obrigatoriamente `capture_mode_for_dictation()` que retorna `CaptureMode::MicOnly` (nunca captura áudio de saída do sistema durante ditado).
- **Modos de Acionamento (`DictationConfig`):**
  - `hotkey` (default `"Alt+Space"` no stub existente; configurável para atalhos sem conflito no macOS/Windows/Linux como `Fn` / `Option+Space` / `Ctrl+Shift+D`).
  - Suporte a **Toggle** (pressionar para iniciar, pressionar novamente ou silêncio contínuo > `auto_stop_silence_ms` para encerrar) e **Push-to-Talk** (segurar para falar, soltar para transcrever).
- **Pipeline Baixa Latência:**
  1. Ao ativar o atalho, grava o `AudioFrame` em ring buffer efêmero na RAM (sem criar pasta em `recordings/`, preservando a higiene do workspace de reuniões).
  2. Exibe mini-pílula *stealth* flutuante (`NSPanel` com `.nonactivatingPanel` + `sharingType = .none` no macOS; `WS_EX_NOACTIVATE` + `WDA_EXCLUDEFROMCAPTURE` no Windows) mostrando apenas medidor RMS e estado (`Ouvindo...` → `Transcrevendo...`). **Regra crítica:** a pílula jamais pode roubar foco (`Key Window`) do editor/browser onde o usuário vai receber o texto.
  3. `kage-core-vad` remove silêncio das bordas e detecta fim de enunciado (*endpointing*).
  4. `kage-core-stt` transcreve com `hotwords` do glossário técnico do usuário, preferindo provedores de baixa latência configurados no `kage-core-router` (`Apple SpeechAnalyzer` / `Parakeet` / `Whisper Turbo` / `Groq` conforme `PrivacyProfile`).
- **Inserção no Cursor e Restauração Segura de Clipboard (`auto_paste` & `restore_clipboard`):**
  1. **Guarda de Segurança (`SecureInput`):** no macOS, antes de injetar teclas ou alterar o clipboard, consulta `IsSecureEventInputEnabled()`. Se verdadeiro (campo de senha, `sudo` no Terminal, cofre de senhas), **não** injeta `Cmd+V` sintético; cancela ou notifica discretamente que a injeção automática é bloqueada em campos protegidos.
  2. **Snapshot do Clipboard:** antes de gravar o texto transcrito, lê e guarda em memória os conteúdos existentes do clipboard (`text`, `html`/RTF ou `image` via `NSPasteboard` no macOS / `arboard` cross-platform) junto com o `changeCount` (macOS) para detectar se outro app modificou o clipboard durante a operação.
  3. **Colagem Sintética:** se `auto_paste == true`, escreve o texto final no clipboard, aguarda `15–25 ms` e dispara `Cmd+V` (via `CGEvent` com flag `.maskCommand` no macOS — requer permissão TCC *Accessibility* persistida pelo `ADR-0003`) ou `Ctrl+V` (`SendInput` no Windows; `wtype` no Wayland / `xdotool` no X11).
  4. **Restauração:** aguarda `paste_settle_ms` (default `120 ms` para dar tempo ao Electron/browser/app alvo ler a área de transferência) e, se `restore_clipboard == true` e o `changeCount` não tiver sido alterado externamente, restaura o conteúdo original do clipboard.
  5. **Degradação Graciosa:** se a permissão *Accessibility* estiver revogada no macOS, o módulo deixa o texto transcrito no clipboard, não tenta restaurar o anterior por cima dele e emite aviso discreto no HUD (`"Texto copiado — conceda Accessibility para colagem automática"`).

---

### 3.3 Contrato da API Local e Servidor MCP (`kage-mod-mcp`)

#### 3.3.1 Configuração, Rede e Segurança Local (`LocalApiConfig`)
- **Endereço Padrão:** `bind_addr = "127.0.0.1:17495"` (preservado de `kage-mod-mcp/src/lib.rs`).
- **Regra de Segurança de Rede:**
  - Recusa iniciar em `0.0.0.0` ou IP não-loopback a menos que o usuário habilite flag explícita (`allow_non_loopback = true`) **e** configure um `auth_token` não vazio.
  - **Proteção contra DNS Rebinding:** middleware Axum valida rigorosamente o header `Host` contra `127.0.0.1:<port>`, `[::1]:<port>` e `localhost:<port>`, e restringe CORS apenas às origens declaradas (vazio por padrão, bloqueando chamadas arbitrárias de páginas web abertas no browser!).
  - **Autenticação Local Opcional / Recomendada:** quando `auth_token` está configurado (ou gerado automaticamente em `<root_dir>/_system/mcp-api.token` com permissão `0600`), todas as rotas HTTP (`/v1/*` e `/mcp`) exigem `Authorization: Bearer <token>`.

#### 3.3.2 Contratos HTTP REST (OpenAI-Compatible + Extensões Voicebox)

| Método & Rota | Compatibilidade | Propósito |
| :--- | :--- | :--- |
| `GET /health` | KageKoe | Liveness do servidor HTTP local e status sumário de runtime (sem expor segredos). |
| `GET /v1/voice-studio/status` | KageKoe | Estado do `VoiceEngineTier` ativo, backend (`mlx`/`cuda`/`cpu`/`ort`), uso estimado de VRAM, estado do sidecar e modelos instalados. |
| `POST /v1/audio/speech` | **OpenAI-Compatible** | Síntese TTS com compatibilidade direta com SDKs OpenAI (`openai-python`, `openai-node`, scripts `curl`). |
| `GET /v1/profiles` *(alias `GET /v1/audio/voices`)* | Voicebox / OpenAI-like | Lista todos os `VoiceProfile`s cadastrados (ONNX, clonados, Voice Design, remotos). |
| `POST /v1/profiles/clone` | Voicebox | Cria `VoiceProfile` a partir de áudio (~10s) com auto-transcrição opcional via `kage-core-stt`. |
| `POST /v1/profiles/design` | Voicebox | Cria `VoiceProfile` via prompt textual (`voice_design_prompt`) usando Qwen3-TTS VoiceDesign / OmniVoice. |
| `DELETE /v1/profiles/{profile_id}` | Voicebox | Remove perfil e respectivos arquivos em `_system/voiceprints/profiles/<id>/`. |
| `GET /v1/profiles/{profile_id}/sample` | Voicebox | Retorna áudio de referência ou preview do perfil (`audio/wav`). |

**Contrato Detalhado — `POST /v1/audio/speech`:**

*Request JSON:*
```json
{
  "model": "qwen3-tts-1.7b",
  "input": "Resumo executivo da reunião de arquitetura realizado hoje.",
  "voice": "profile:8b6c2c34-9d2a-4d7e-9c9a-41b3f4f20a11",
  "response_format": "mp3",
  "speed": 1.0,
  "x_kage": {
    "engine_tier": "LocalVoiceboxSidecar",
    "language": "pt-BR",
    "instructions": "Tom executivo calmo, dicção clara, ritmo moderado.",
    "seed": 42,
    "allow_fallback_generic_voice": false
  }
}
```

*Regras de mapeamento OpenAI → KageKoe:*
- `voice`: aceita UUID de `VoiceProfile`, prefixo `profile:<uuid>`, nome exato do perfil, ou nomes padrão do OpenAI (`alloy`, `echo`, `fable`, `onyx`, `nova`, `shimmer`) mapeados para vozes default do `EmbeddedOnnx` (`kokoro-onnx`) quando nenhum perfil customizado for especificado.
- `model`: aceita identificadores como `kokoro-onnx`, `qwen3-tts-0.6b`, `qwen3-tts-1.7b`, `chatterbox-multilingual`, `omnivoice`, `hume-tada`, ou aliases OpenAI `tts-1` / `tts-1-hd` / `gpt-4o-mini-tts` (resolvidos via router para o tier padrão configurado).
- `response_format`: `mp3` (default OpenAI), `wav`, `opus`, `flac`, `aac`, `pcm` (`s16le` 24kHz mono).
- `speed`: validado no intervalo `[0.25, 4.0]`.
- `stream` (opcional via `x_kage.stream: true`): quando suportado pela engine (`EmbeddedOnnx` por frase/sentença ou `pcm`/`mp3` chunked HTTP), envia `Transfer-Encoding: chunked` com menor TTFB; caso contrário retorna áudio completo em `200 OK`.
- `Response`: `200 OK` com `Content-Type` adequado (`audio/mpeg`, `audio/wav`, `audio/opus`, `audio/flac`, `audio/aac`, `audio/pcm`), além dos headers diagnósticos `X-Kage-Engine-Tier`, `X-Kage-Engine-Model` e `X-Kage-Synthesis-Ms`.
- `Errors`: envelope padrão OpenAI:
```json
{
  "error": {
    "message": "Voice Studio sidecar is stopped and auto_start is disabled.",
    "type": "runtime_unavailable",
    "param": "x_kage.engine_tier",
    "code": "sidecar_unavailable"
  }
}
```
Códigos HTTP: `400` (payload inválido / `input` vazio ou acima do limite), `401` (Bearer inválido), `404` (`voice` profile inexistente), `422` (idioma incompatível com engine selecionada), `451` / `403` (tentativa de rota cloud com `PrivacyProfile::AirGappedLocalOnly`), `503` (runtime/sidecar indisponível).

**Contrato Detalhado — `POST /v1/profiles/clone`:**
- Suporta `multipart/form-data` (`name`, `audio` file, `reference_text` opcional, `auto_transcribe` bool default `true`, `language` opcional, `consent_confirmed` bool) **ou** `application/json` (`audio_path` obrigatoriamente contido dentro de `WorkspacePaths::root_dir` após canonicalização para evitar *path traversal*).
- Response `201 Created`:
```json
{
  "id": "8b6c2c34-9d2a-4d7e-9c9a-41b3f4f20a11",
  "name": "Minha Voz Executiva",
  "engine_tier": "LocalVoiceboxSidecar",
  "reference_audio": "_system/voiceprints/profiles/8b6c2c34-9d2a-4d7e-9c9a-41b3f4f20a11/reference.wav",
  "reference_transcript": "Esta é uma amostra curta gravada localmente para calibrar meu perfil de voz.",
  "transcript_source": "kage-core-stt:apple_speech",
  "speech_duration_ms": 9840,
  "language": "pt-BR"
}
```

**Contrato Detalhado — `POST /v1/profiles/design`:**
- Request JSON:
```json
{
  "name": "Narrador Técnico PT-BR",
  "voice_design_prompt": "Voz masculina grave, entre 35 e 45 anos, sotaque português brasileiro neutro, ritmo articulado de documentário.",
  "language": "pt-BR",
  "engine": "qwen3-tts-voicedesign",
  "preview_text": "Bem-vindos ao briefing semanal de engenharia."
}
```
- Response `201 Created`: retorna `VoiceProfile` criado + `preview_audio_url` (`/v1/profiles/{id}/sample`).

#### 3.3.3 Servidor MCP (`rmcp`) — Transportes, Tools, Resources e Prompts
Implementado em `kage-mod-mcp` usando o SDK oficial **`rmcp`** (com `schemars` para geração de JSON Schema tipado):
- **Transportes:**
  1. **`stdio` (`enable_mcp_stdio = true`):** executado pelo binário do Anel Externo (`kagekoe mcp stdio` ou `kage-mcp`, mantendo `kage-core-cli` livre de dependências de módulos externos) para integração direta com Antigravity, Claude Desktop, Cursor e Zed. Logs nunca vão para `stdout` (apenas `stderr` / arquivo em `_system/logs/`).
  2. **`Streamable HTTP` local (`enable_mcp_streamable_http`):** montado em `POST /mcp` e `GET /mcp` no mesmo servidor `axum` em `127.0.0.1:17495`, respeitando checagem de `Origin` e `Authorization: Bearer`.

**Catálogo de Ferramentas MCP (`Tools`):**

| Tool Name | Domínio | Parâmetros Principais (Schema) | Comportamento / Anotações |
| :--- | :--- | :--- | :--- |
| `kage_search_transcripts` | Core Storage | `query: String`, `limit?: u32`, `from_date?: String`, `to_date?: String`, `speaker?: String` | Busca FTS5 em `index.sqlite` retornando snippets, `session_id` e `start_ms`. (`readOnlyHint: true`) |
| `kage_list_sessions` | Core Storage | `limit?: u32`, `offset?: u32`, `tag?: String`, `has_summary?: bool` | Lista reuniões em `WorkspacePaths::recordings_dir`. (`readOnlyHint: true`) |
| `kage_get_session` | Core Storage | `session_id: Uuid`, `include_transcript?: bool`, `include_summary?: bool`, `include_notes?: bool` | Lê `metadata.json`, `summary.md`, `notes.md`, `transcript.txt`. (`readOnlyHint: true`) |
| `kage_summarize_session` | Summarizer | `session_id: Uuid`, `template_id?: String`, `output_language?: String`, `force_regenerate?: bool` | Aciona `kage-mod-summarizer` para gerar/atualizar `summary.md`. (`idempotentHint: true`) |
| `voice_list_profiles` | Voice Studio | `tier?: VoiceEngineTier` | Lista perfis `VoiceProfile` cadastrados e tiers disponíveis. (`readOnlyHint: true`) |
| `voice_synthesize` | Voice Studio | `text: String`, `voice_profile_id?: Uuid`, `tier?: VoiceEngineTier`, `format?: String`, `speed?: f32`, `output_filename?: String` | Sintetiza para `<root_dir>/stories/_mcp_outputs/` (nunca aceita path arbitrário fora do workspace!), retorna path, duração e tamanho. |
| `voice_clone_profile` | Voice Studio | `name: String`, `audio_path: String`, `reference_text?: String`, `language?: String` | Valida path dentro do workspace, auto-transcreve via `kage-core-stt` se `reference_text` omitido e cria perfil. |
| `voice_design_profile` | Voice Studio | `name: String`, `voice_design_prompt: String`, `language?: String`, `preview_text?: String` | Cria perfil por descrição textual via `Qwen3-TTS VoiceDesign` / `OmniVoice`. |
| `voice_create_story_from_session` | Voice Studio | `session_id: Uuid`, `style: "solo"|"dialogue"`, `host_profile_ids: Uuid[]`, `export_format: "m4b"|"mp3"`, `auto_render?: bool` | Executa pipeline Meeting-to-Podcast e retorna `story_slug` e caminho do projeto/áudio. |
| `voice_runtime_control` | Voice Studio | `action: "status"|"warmup"|"unload"` | Consulta status/VRAM, aquece sidecar sob demanda ou força descarregamento para liberar RAM/VRAM. |

**Resources & Prompts MCP:**
- **Resources:**
  - `kage://sessions/{session_id}/metadata` (`application/json`)
  - `kage://sessions/{session_id}/transcript` (`text/plain`)
  - `kage://sessions/{session_id}/summary` (`text/markdown`)
  - `kage://voice/profiles` (`application/json`)
  - `kage://voice/stories/{slug}` (`application/json`)
- **Prompts:**
  - `meeting_to_podcast_script`: formata transcrição/resumo de uma reunião em roteiro de diálogo com pausas e marcadores de capítulo pronto para `StoryProject`.
  - `audiobook_narration_prep`: converte textos longos/documentos em blocos com marcações prosódicas e troca de narrador.

**Exemplo de Configuração para Clientes MCP (Antigravity / Claude Desktop / Cursor):**
```json
{
  "mcpServers": {
    "kage-koe": {
      "command": "/Applications/KageKoe.app/Contents/MacOS/KageKoe",
      "args": ["mcp", "stdio"],
      "env": {
        "KAGE_KOE_DATA_DIR": "/Users/meu-usuario/Meetings"
      }
    }
  }
}
```

---

### 3.4 Modelo de Dados, Editor Timeline Multi-Track e Pipeline de Exportação (MP3/M4B)

#### 3.4.1 Estrutura de Pastas e Schema `project.json`
Cada projeto de história, audiobook ou podcast executivo vive sob `WorkspacePaths::stories_dir` (`<root_dir>/stories/<slug>/`):

```text
<WorkspacePaths.stories_dir>/
└── 2026-12-04_briefing-arquitetura/
    ├── project.json                  # Fonte de verdade declarativa (versionada)
    ├── script.md                     # Roteiro original editável (opcional)
    ├── cover.png                     # Capa opcional embutida em ID3/M4B
    ├── clips/
    │   ├── seg_001_a91f3c.wav        # Clipe sintetizado em cache (24kHz/44.1kHz PCM)
    │   └── seg_001_a91f3c.peaks.bin  # Envelope RMS/Peak pré-computado para a UI
    ├── assets/
    │   └── bgm_ambient.flac          # Trilha de fundo ou efeitos sonoros (opcional)
    └── exports/
        ├── briefing-arquitetura.m4b  # Audiobook/podcast com capítulos e capa
        └── briefing-arquitetura.mp3  # MP3 com tags ID3v2.4 CHAP/CTOC
```

**Schema `project.json` (`schema_version = 1`):**
```json
{
  "schema_version": 1,
  "id": "c72e7c44-89ef-4f7c-8a72-19e7ad2d9a10",
  "slug": "2026-12-04_briefing-arquitetura",
  "title": "Briefing Semanal — Arquitetura kage-koe",
  "author": "KageKoe Voice Studio",
  "source_session_ids": ["3f9e7f12-0d52-41af-98bb-f71f7902a1d2"],
  "created_at": "2026-12-04T19:00:00Z",
  "updated_at": "2026-12-04T19:12:00Z",
  "mix_settings": {
    "target_sample_rate_hz": 44100,
    "channels": 2,
    "target_lufs": -16.0,
    "true_peak_limit_dbtp": -1.0,
    "ducking": {
      "enabled": true,
      "attenuation_db": -12.0,
      "attack_ms": 120,
      "release_ms": 500
    }
  },
  "tracks": [
    { "index": 0, "name": "Host A (Narrador)", "kind": "Dialogue", "gain_db": 0.0, "muted": false, "solo": false },
    { "index": 1, "name": "Host B (Arquiteto)", "kind": "Dialogue", "gain_db": 0.0, "muted": false, "solo": false },
    { "index": 2, "name": "Trilha Ambiente", "kind": "MusicBed", "gain_db": -14.0, "muted": false, "solo": false }
  ],
  "segments": [
    {
      "track_index": 0,
      "start_ms": 1500,
      "voice_profile_id": "8b6c2c34-9d2a-4d7e-9c9a-41b3f4f20a11",
      "text": "Olá, bem-vindos ao resumo técnico da revisão de arquitetura.",
      "segment_id": "f45f3b0e-7dc1-4f42-b1a0-8f8a4b252200",
      "duration_ms": 4280,
      "pause_after_ms": 450,
      "speed": 1.0,
      "gain_db": 0.0,
      "fade_in_ms": 10,
      "fade_out_ms": 20,
      "instructions": "Tom cordial e objetivo",
      "clip_path": "clips/seg_001_a91f3c.wav",
      "clip_hash": "blake3:a91f3c..."
    }
  ],
  "music_regions": [
    {
      "id": "e12b...",
      "track_index": 2,
      "start_ms": 0,
      "end_ms": 180000,
      "asset_path": "assets/bgm_ambient.flac",
      "fade_in_ms": 1500,
      "fade_out_ms": 3000,
      "loop_asset": true
    }
  ],
  "chapters": [
    { "id": "ch-1", "title": "Abertura e Decisões do Core", "start_ms": 0, "end_ms": 62000 },
    { "id": "ch-2", "title": "Próximos Passos e Riscos", "start_ms": 62000, "end_ms": 180000 }
  ]
}
```
*(Nota de compatibilidade: cada entrada de `segments` contém exatamente os 4 campos obrigatórios de `StoryTrackSegment` — `track_index`, `start_ms`, `voice_profile_id`, `text` — acrescidos de campos opcionais com `#[serde(default)]`.)*

#### 3.4.2 Arquitetura do Editor Timeline Multi-Track
- **Importador de Roteiro Markdown:** parser determinístico aceita blocos como `# Capítulo: <título>`, `**Personagem:** <fala>`, `[pause:750ms]` e `[style:entusiasmado]`, mapeia cada personagem para um `VoiceProfile` e cria as faixas e capítulos iniciais automaticamente.
- **Separação Frontend React/TS vs Backend Rust:**
  - A UI no Tauri (`apps/desktop`) exibe múltiplas faixas horizontais (eixo X = tempo em ms com zoom, snap magnético ao fim do clipe anterior + `pause_after_ms`, marcadores de capítulo na régua superior e playhead sincronizado).
  - **Otimização de Memória na WebView:** o backend Rust calcula uma tabela compacta de *waveform peaks* (`~250 bins/s`, pares `(min_i8, max_i8)`) quando cada clipe é sintetizado, salvando `.peaks.bin`. A WebView desenha `<canvas>` usando apenas esses kilobytes, sem nunca decodificar dezenas de megabytes de PCM em JavaScript.
  - **Cache Incremental por Hash de Conteúdo:** `clip_hash = BLAKE3(profile_id, engine_id, model_version, text, speed, seed, instructions)`. Ao editar o texto ou perfil de um único bloco na timeline, apenas esse bloco é re-sintetizado.
  - **Modo Auto-Ripple por Faixa:** quando um clipe re-sintetizado muda de duração (`delta_ms`), a UI/engine oferece modo *Ripple* (desloca automaticamente blocos posteriores e capítulos ligados) ou *Lock Timecode* (avisa se houver sobreposição na mesma faixa).
  - **Preview na Timeline:** clipe individual ou trecho da timeline pode ser reproduzido via `Web Audio API` (lendo os clipes via protocolo `asset:` local com `gain` e `fade` em tempo real) ou render parcial rápido em Rust.

#### 3.4.3 Pipeline de Mixagem e Exportação em Rust (MP3 e M4B com Capítulos)

```mermaid
flowchart LR
    P["project.json + clips WAV + assets BGM"] --> Dec["Decodificacao Multi-formato (symphonia)"]
    Dec --> Res["Reamostragem Sinc Unificada 44.1kHz (rubato)"]
    Res --> TrackMix["Soma por Faixa + Gain + Fades"]
    TrackMix --> Duck["Sidechain Auto-Ducking (Voz atenua MusicBed)"]
    Duck --> Norm["Normalizacao LUFS (-16 LUFS) + True-Peak Limiter (-1 dBTP)"]
    Norm --> EncMp3["Export MP3 (mp3lame-encoder + ID3v2.4 CHAP/CTOC)"]
    Norm --> EncM4b["Export M4B (AAC + MP4 Atoms chpl + tx3g + ilst)"]
```

1. **Decodificação e Alinhamento:** cada clipe e asset de música é decodificado via **`symphonia`** para `Vec<f32>` planar.
2. **Reamostragem (`rubato`):** engines diferentes geram taxas distintas (Kokoro ~24 kHz, Qwen3-TTS ~24 kHz, músicas 44.1/48 kHz). O pipeline converte todas as entradas para o `target_sample_rate_hz` do projeto (`44_100 Hz` ou `48_000 Hz`) usando `rubato::FftFixedIn` (alta qualidade sem aliasing).
3. **Mixagem Offline + Sidechain Auto-Ducking:**
   - Processa em blocos de 10 ms (`441` frames @ 44.1 kHz).
   - Calcula envelope RMS da soma das faixas `Dialogue`/`Narration`; sempre que o nível ultrapassar o threshold (ex.: `-34 dBFS`), aplica redução suave até `attenuation_db` (`-12 dB`) nas faixas `MusicBed` usando coeficientes exponenciais de `attack_ms` (`120 ms`) e `release_ms` (`500 ms`).
   - Aplica normalização integrada aproximada para `-16 LUFS` (estéreo) / `-19 LUFS` (mono) seguida de *brickwall true-peak limiter* a `-1.0 dBTP` para evitar distorção na codificação lossy.
4. **Codificação e Metadados de Capítulos:**
   - **MP3 (`output.mp3`):** codificado via `mp3lame-encoder` (ou sidecar `ffmpeg` opcional caso o build desative `libmp3lame` C-FFI), gravando tags **ID3v2.4** (`id3` crate): `TIT2`, `TPE1`, `TALB`, `APIC` (capa) e frames padrão **Podcast Chapters** (`CHAP` por capítulo + `CTOC` raiz), compatíveis com Apple Podcasts, Pocket Casts, Overcast e VLC.
   - **M4B (`output.m4b` — Audiobook AAC + Capítulos MP4):**
     - **Codificação AAC:** no macOS (prioridade #1), utiliza `AudioToolbox` / `AVAssetWriter` via ponte Swift (`native/macos-bridge`) para AAC hardware/nativo com zero dependência externa; em Windows/Linux, utiliza adapter `ffmpeg` local (descoberto no PATH ou binário opcional em `_system/tools/`) — caso ausente, o módulo exporta **MP3 com capítulos + WAV/FLAC lossless** nativamente sem falhar o build.
     - **Escrita de Capítulos e Metadados MP4:** escreve tanto o átomo **`chpl`** (Nero-style chapter list em `moov.udta`) quanto a trilha **`tx3g` timed-text** referenciada por `tref/chap` no track de áudio (padrão exigido pelo **Apple Books** e iOS), além dos átomos `moov.udta.meta.ilst` (`©nam`, `©ART`, `©alb`, `covr`).

---

### 3.5 Hardware, Orçamento por Engine, Matriz de Idiomas e Ativação Sob Demanda

#### 3.5.1 Requisitos de Hardware e Backend de Aceleração

| Plataforma / Acelerador | Hardware Recomendado | Backend Sidecar `uv` | Comportamento Esperado |
| :--- | :--- | :--- | :--- |
| **macOS Apple Silicon (Prioridade #1)** | M1/M2/M3/M4 com **>= 16 GB** Unified Memory (ideal **24–32+ GB** para Qwen3 1.7B + STT/LLM coexistentes) | `mlx` / `mlx-audio` (`Metal`) + `ort` (`CoreML`/CPU) | Melhor eficiência energética; `EmbeddedOnnx` roda em ~150–350 MB RAM; modelos MLX 4-bit/8-bit rodam em memória unificada sem copiar host↔GPU. |
| **Windows / Linux NVIDIA GPU** | GPU com **>= 6 GB VRAM** (ideal **8–12 GB** para 1.7B fp16/bf16) + CUDA 12.x | `torch` (`cu124`) | Alta vazão em batch para capítulos longos; exige `idle_shutdown` rigoroso para não disputar VRAM com jogos/LLMs. |
| **Linux AMD GPU** | Radeon RX 7000/8000 com ROCm suportado | `torch` (`rocm`) | Suporte *best-effort*; fallback automático para CPU ou `EmbeddedOnnx` se driver ROCm ausente. |
| **CPU-Only (Qualquer SO, <= 8 GB RAM)** | x86_64 AVX2 ou ARM64 NEON | `EmbeddedOnnx` (`ort`) ou `cpu` wheel | **Recomendação:** manter apenas `EmbeddedOnnx` (`Kokoro-82M`). Modelos 1.7B em CPU pura têm `RTF > 3.0` (mais lento que tempo real). |

#### 3.5.2 Orçamento de Disco, RAM/VRAM e Capacidades por Engine
*(Nota de engenharia: números de disco e RAM/VRAM variam conforme quantização — ex.: `4-bit`/`8-bit` MLX vs `fp16`/`bf16` PyTorch — e incluem cache de contexto durante síntese. Valores abaixo representam faixas operacionais conservadoras a serem aferidas pelo manifesto de modelos antes do download.)*

| Engine / Modelo | Tier | Disco Estimado (Pesos) | Pico RAM / VRAM Estimado | Clonagem ~10s | Voice Design | Expressividade / Diferencial | Licença dos Pesos (Verificar no Download) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Kokoro-82M (ONNX)** | Tier A (`EmbeddedOnnx`) | ~80–330 MB | ~150–400 MB RAM | Não | Não | Ultraleve, latência baixíssima, zero Python | Apache-2.0 |
| **Kokoro (Sidecar)** | Tier B (`LocalVoiceboxSidecar`) | ~350 MB (+venv) | ~0.6–1.0 GB | Não | Não | Útil se sidecar já ativo com outras vozes | Apache-2.0 |
| **Qwen3-TTS 0.6B (Base / Custom)** | Tier B (`LocalVoiceboxSidecar`) | ~1.2–1.8 GB *(quant.)* | ~1.5–2.8 GB | **Sim** | Parcial (preset/instruct) | Melhor equilíbrio leveza × clonagem em Apple Silicon 16 GB | Apache-2.0 *(confirmar variante)* |
| **Qwen3-TTS 1.7B (Base / VoiceDesign)** | Tier B (`LocalVoiceboxSidecar`) | ~3.4–4.2 GB *(fp16/mlx)* | ~3.5–6.0 GB | **Sim** | **Sim (nativo)** | Fidelidade alta em clonagem zero-shot e controle por texto | Apache-2.0 *(confirmar variante)* |
| **Chatterbox (Standard / Multilingual / Turbo)** | Tier B (`LocalVoiceboxSidecar`) | ~1.5–3.2 GB | ~2.5–5.0 GB | **Sim** | Não | Forte controle prosódico/emocional (`exaggeration`) e suporte multilíngue | MIT *(Resemble AI)* |
| **OmniVoice** | Tier B (`LocalVoiceboxSidecar`) | ~1.5–3.5 GB | ~2.5–5.0 GB | **Sim** | **Sim** | Cobertura ampla de idiomas (23+ idiomas) e clonagem unificada | Verificar licença upstream no manifesto |
| **HumeAI TADA** | Tier B (`LocalVoiceboxSidecar`) | ~2.0–4.5 GB | ~3.0–6.0 GB | Conforme variante | Via estilo | Expressividade paralinguística e naturalidade conversacional | Verificar licença upstream (TADA/Hume) no manifesto |

*(Nota sobre orçamento do ambiente Python `uv`: o runtime CPython + pacotes base `fastapi`/`uvicorn`/`torch` ou `mlx-audio` adiciona aproximadamente **~0.8–1.5 GB** no macOS MLX/CPU e **~3.5–5.5 GB** no Windows/Linux com wheels `CUDA` em `_system/runtimes/voice-studio/.venv`.)*

#### 3.5.3 Matriz de Idiomas e Estratégia de Seleção

| Idioma | Tier A (`EmbeddedOnnx` — Kokoro) | Tier B (`LocalVoiceboxSidecar` Recomendado) | Tier C (`RemoteOrCloudApi`) | Regra de Roteamento Padrão |
| :--- | :--- | :--- | :--- | :--- |
| **`pt-BR` (Português Brasil)** | Suporte parcial / qualidade limitada no pacote base | **Qwen3-TTS** / **Chatterbox Multilingual** / **OmniVoice** | ElevenLabs / Gemini TTS / OpenAI | Preferir Tier B (`Chatterbox Multilingual` ou `Qwen3-TTS`) para clonagem/histórias em PT-BR; fallback para Tier C se `HybridWithLocalFallback`. |
| **`en-US` / `en-GB` (Inglês)** | **Excelente** (`Kokoro-82M` nativo, RTF < 0.2) | **Qwen3-TTS** / **Chatterbox** / **HumeAI TADA** / **Kokoro** | OpenAI / ElevenLabs / Cartesia | `EmbeddedOnnx` para leitura rápida e ditado/briefings; Tier B para clonagem, Voice Design ou TADA expressivo. |
| **`es`, `fr`, `de`, `it` (Europeus)** | Suporte variável por voice pack | **OmniVoice** / **Chatterbox Multilingual** / **Qwen3-TTS** | ElevenLabs / OpenAI / Gemini | Tier B (`OmniVoice` / `Chatterbox Multilingual`) prioritário; checagem de suporte no manifesto do modelo antes da síntese. |
| **`ja`, `zh`, `ko` (CJK)** | Kokoro suporta `ja`/`zh` | **Qwen3-TTS** (excelente `zh`/`ja`/`en`) / **OmniVoice** | ElevenLabs / Gemini | `Qwen3-TTS` prioritário para japonês/mandarim e alternância bilíngue (`code-switching` EN+ZH/JA). |

#### 3.5.4 Fluxo de Ativação Sob Demanda na UI e CLI (Provisionamento & Teardown)

```mermaid
flowchart TD
    Start["Usuario abre aba Voice Studio ou executa kagekoe voice setup"] --> CheckA{"Pesos Kokoro ONNX instalados?"}
    CheckA -- "Nao" --> OfferA["Oferecer Nivel 1 leve (80-330 MB, zero Python)"]
    CheckA -- "Sim" --> ReadyA["Nivel 1 EmbeddedOnnx pronto"]
    OfferA --> ReadyA

    ReadyA --> WantSidecar{"Usuario solicita Clonagem, Voice Design ou Qwen3/Chatterbox/TADA?"}
    WantSidecar -- "Nao" --> EndLight["Operacao apenas com Nivel 1 + opcional Cloud"]
    WantSidecar -- "Sim" --> ProbeHW["Detectar Hardware (Apple Silicon MLX vs CUDA vs CPU) + Espaco Livre"]
    ProbeHW --> Confirm["Exibir dialogo com tamanho em disco, RAM/VRAM minima e licenca dos pesos"]
    Confirm -- "Aprovado" --> InstallUV["Baixar uv standalone (SHA-256) -> criar _system/runtimes/voice-studio/.venv"]
    InstallUV --> PullModel["Baixar pesos do modelo escolhido para _system/models/tts/ (SHA-256)"]
    PullModel --> Boot["SidecarSupervisor inicia worker (127.0.0.1 + token + idle timer 15m)"]
    Boot --> Active["Voice Studio completo ativo (Tier B)"]
    Active -- "Ocioso 15 min ou comando unload" --> Unload["Descarregar modelos e encerrar processo (0 MB VRAM/RAM)"]
    Active -- "Botao Desinstalar Runtime" --> Teardown["Remover _system/runtimes/voice-studio/ preservando stories/ e recordings/"]
```

**Comandos CLI Complementares (no binário do Anel Externo `kagekoe voice ...`, preservando `kage-core-cli` isolado no Core):**
- `kagekoe voice status`: exibe tier ativo, backend de hardware, PID/porta do sidecar (se vivo) e espaço ocupado em `_system/runtimes/` e `_system/models/tts/`.
- `kagekoe voice install-runtime [--backend auto|mlx|cuda|cpu]`: provisiona `uv` + `.venv` em `_system/runtimes/voice-studio/`.
- `kagekoe voice pull-model <model-id>`: baixa pesos verificados por SHA-256 para `WorkspacePaths::models_dir`.
- `kagekoe voice unload`: encerra imediatamente o sidecar e libera RAM/VRAM.
- `kagekoe voice uninstall-runtime [--purge-models]`: teardown limpo sem afetar `recordings/` nem `stories/`.

---

## 4. Interfaces Rust Concretas, Dependências, Testes e Riscos

### 4.1 Contratos Rust Preservados e Estendidos

> [!IMPORTANT]
> **Compatibilidade Estrita com os Stubs Existentes:** Todos os símbolos atualmente definidos em [`kage-mod-voice-studio/src/lib.rs`](../../crates/modules/kage-mod-voice-studio/src/lib.rs), [`kage-mod-dictation/src/lib.rs`](../../crates/modules/kage-mod-dictation/src/lib.rs) e [`kage-mod-mcp/src/lib.rs`](../../crates/modules/kage-mod-mcp/src/lib.rs) são preservados com seus nomes, variantes e campos públicos exatos. Novos campos usam `#[serde(default)]` ou structs/traits complementares para não quebrar chamadores existentes.

#### 4.1.1 `crates/modules/kage-mod-voice-studio`
```rust
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kage_core_bus::SessionId;
use kage_core_router::PrivacyProfile;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum VoiceStudioError {
    #[error("runtime do Voice Studio não instalado ou offline: {0}")]
    RuntimeUnavailable(String),
    #[error("erro na síntese/clonagem de voz: {0}")]
    Synthesis(String),
    #[error("áudio de referência inválido para clonagem: {0}")]
    InvalidReferenceAudio(String),
    #[error("operação bloqueada pela política de privacidade ({0:?})")]
    PrivacyPolicyBlocked(PrivacyProfile),
    #[error("falha no pipeline de mixagem/exportação: {0}")]
    Export(String),
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VoiceEngineTier {
    EmbeddedOnnx,
    LocalVoiceboxSidecar,
    RemoteOrCloudApi,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceProfile {
    pub id: Uuid,
    pub name: String,
    pub engine_tier: VoiceEngineTier,
    pub reference_audio: Option<PathBuf>,
    pub voice_design_prompt: Option<String>,
    // === Extensões compatíveis via #[serde(default)] ===
    #[serde(default)]
    pub engine_id: Option<String>, // ex: "kokoro-onnx", "qwen3-tts-1.7b", "chatterbox"
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub reference_transcript: Option<String>,
    #[serde(default)]
    pub consent_confirmed: bool,
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryTrackSegment {
    pub track_index: u32,
    pub start_ms: u64,
    pub voice_profile_id: Uuid,
    pub text: String,
    // === Extensões compatíveis via #[serde(default)] ===
    #[serde(default)]
    pub segment_id: Option<Uuid>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub pause_after_ms: u64,
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default)]
    pub fade_in_ms: u32,
    #[serde(default)]
    pub fade_out_ms: u32,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub clip_path: Option<PathBuf>,
    #[serde(default)]
    pub clip_hash: Option<String>,
}

fn default_speed() -> f32 {
    1.0
}

#[async_trait]
pub trait VoiceSynthesisClient: Send + Sync {
    async fn synthesize_to_file(
        &self,
        profile: &VoiceProfile,
        text: &str,
        output_path: PathBuf,
    ) -> Result<PathBuf, VoiceStudioError>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceSynthesisOptions {
    pub language: Option<String>,
    pub speed: f32,
    pub instructions: Option<String>,
    pub seed: Option<u64>,
    pub allow_fallback_generic_voice: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloneVoiceRequest {
    pub name: String,
    pub audio_path: PathBuf,
    pub reference_transcript: Option<String>,
    pub auto_transcribe_with_core_stt: bool,
    pub language_hint: Option<String>,
    pub engine_id: String,
    pub consent_confirmed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceDesignRequest {
    pub name: String,
    pub voice_design_prompt: String,
    pub language: String,
    pub engine_id: String,
    pub preview_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SidecarState {
    NotInstalled,
    Installing,
    Stopped,
    Starting,
    Ready,
    Synthesizing,
    Stopping,
    Faulted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SidecarStatus {
    pub state: SidecarState,
    pub bind_url: Option<String>,
    pub backend: Option<String>,
    pub loaded_engine: Option<String>,
    pub idle_remaining_secs: Option<u64>,
}

#[async_trait]
pub trait VoiceStudioManager: VoiceSynthesisClient {
    async fn synthesize_with_options(
        &self,
        profile: &VoiceProfile,
        text: &str,
        options: &VoiceSynthesisOptions,
        output_path: PathBuf,
    ) -> Result<PathBuf, VoiceStudioError>;

    async fn clone_profile(&self, request: CloneVoiceRequest) -> Result<VoiceProfile, VoiceStudioError>;
    async fn design_profile(&self, request: VoiceDesignRequest) -> Result<VoiceProfile, VoiceStudioError>;
    async fn sidecar_status(&self) -> SidecarStatus;
    async fn unload_sidecar(&self) -> Result<(), VoiceStudioError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PodcastStyle {
    SoloBriefing,
    TwoHostDialogue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PodcastScriptRequest {
    pub session_ids: Vec<SessionId>,
    pub title: String,
    pub attendees: Vec<String>,
    pub summary_markdown: String,
    pub style: PodcastStyle,
    pub output_language: String,
    pub host_names: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryChapter {
    pub id: String,
    pub title: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Porta que desacopla `kage-mod-voice-studio` de `kage-mod-summarizer`.
#[async_trait]
pub trait PodcastScriptGenerator: Send + Sync {
    async fn generate_segments(
        &self,
        request: &PodcastScriptRequest,
        host_profiles: &[VoiceProfile],
    ) -> Result<(Vec<StoryTrackSegment>, Vec<StoryChapter>), VoiceStudioError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Dialogue,
    Narration,
    MusicBed,
    Sfx,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryTrack {
    pub index: u32,
    pub name: String,
    pub kind: TrackKind,
    pub gain_db: f32,
    pub muted: bool,
    pub solo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MusicBedRegion {
    pub id: String,
    pub track_index: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub asset_path: PathBuf,
    pub fade_in_ms: u32,
    pub fade_out_ms: u32,
    pub loop_asset: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoryExportFormat {
    Mp3,
    M4b,
    Wav,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuckingConfig {
    pub enabled: bool,
    pub attenuation_db: f32,
    pub attack_ms: u32,
    pub release_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioMixSettings {
    pub target_sample_rate_hz: u32,
    pub channels: u16,
    pub target_lufs: f32,
    pub true_peak_limit_dbtp: f32,
    pub ducking: DuckingConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryProject {
    pub schema_version: u32,
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub author: Option<String>,
    pub source_session_ids: Vec<SessionId>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub mix_settings: AudioMixSettings,
    pub tracks: Vec<StoryTrack>,
    pub segments: Vec<StoryTrackSegment>,
    pub music_regions: Vec<MusicBedRegion>,
    pub chapters: Vec<StoryChapter>,
    #[serde(default = "default_idle_shutdown")]
    pub idle_shutdown_after: Duration,
}

fn default_idle_shutdown() -> Duration {
    Duration::from_secs(15 * 60)
}
```

#### 4.1.2 `crates/modules/kage-mod-dictation`
```rust
use async_trait::async_trait;
use kage_core_bus::CaptureMode;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DictationTriggerMode {
    #[default]
    Toggle,
    PushToTalk,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictationConfig {
    pub hotkey: String,
    pub auto_paste: bool,
    pub restore_clipboard: bool,
    #[serde(default)]
    pub trigger_mode: DictationTriggerMode,
    #[serde(default)]
    pub language_hint: Option<String>,
    #[serde(default = "default_auto_stop_silence_ms")]
    pub auto_stop_silence_ms: u64,
    #[serde(default = "default_paste_settle_ms")]
    pub paste_settle_ms: u64,
    #[serde(default = "default_max_utterance_secs")]
    pub max_utterance_secs: u64,
}

fn default_auto_stop_silence_ms() -> u64 { 1_800 }
fn default_paste_settle_ms() -> u64 { 120 }
fn default_max_utterance_secs() -> u64 { 180 }

impl Default for DictationConfig {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Space".to_string(),
            auto_paste: true,
            restore_clipboard: true,
            trigger_mode: DictationTriggerMode::Toggle,
            language_hint: None,
            auto_stop_silence_ms: default_auto_stop_silence_ms(),
            paste_settle_ms: default_paste_settle_ms(),
            max_utterance_secs: default_max_utterance_secs(),
        }
    }
}

pub fn capture_mode_for_dictation() -> CaptureMode {
    CaptureMode::MicOnly
}

#[derive(Debug, Error)]
pub enum DictationError {
    #[error("entrada segura (SecureInput) ativa; inserção sintética bloqueada")]
    SecureInputActive,
    #[error("permissão de acessibilidade ausente; texto mantido no clipboard")]
    AccessibilityPermissionMissing,
    #[error("nenhuma fala útil detectada antes do timeout")]
    NoSpeechDetected,
    #[error("falha na captura ou transcrição: {0}")]
    Pipeline(String),
}

#[derive(Debug, Clone)]
pub struct ClipboardSnapshot {
    pub plain_text: Option<String>,
    pub rtf_or_html: Option<Vec<u8>>,
    pub platform_change_count: i64,
}

#[async_trait]
pub trait TextInsertionAdapter: Send + Sync {
    fn is_secure_input_enabled(&self) -> bool;
    fn snapshot_clipboard(&self) -> Result<ClipboardSnapshot, DictationError>;
    fn write_clipboard_text(&self, text: &str) -> Result<(), DictationError>;
    fn send_paste_shortcut(&self) -> Result<(), DictationError>;
    fn restore_clipboard(&self, snapshot: &ClipboardSnapshot) -> Result<(), DictationError>;
}
```

#### 4.1.3 `crates/modules/kage-mod-mcp`
```rust
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalApiConfig {
    pub bind_addr: String,
    pub enable_mcp_stdio: bool,
    pub enable_openai_compat_http: bool,
    #[serde(default = "default_true")]
    pub enable_mcp_streamable_http: bool,
    #[serde(default)]
    pub auth_token: Option<String>,
    #[serde(default)]
    pub allow_non_loopback: bool,
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: usize,
}

fn default_true() -> bool { true }
fn default_max_body_bytes() -> usize { 32 * 1024 * 1024 } // 32 MiB para upload de áudio WAV/MP3

impl Default for LocalApiConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:17495".to_string(),
            enable_mcp_stdio: true,
            enable_openai_compat_http: true,
            enable_mcp_streamable_http: true,
            auth_token: None,
            allow_non_loopback: false,
            max_body_bytes: default_max_body_bytes(),
        }
    }
}

#[derive(Debug, Error)]
pub enum LocalApiError {
    #[error("endereço de bind inválido ou não-loopback sem autorização explícita: {0}")]
    UnsafeBindAddress(String),
    #[error("falha ao iniciar servidor HTTP/MCP local: {0}")]
    Server(String),
}
```

---

### 4.2 Crates e Dependências Recomendadas por Módulo

| Módulo | Crate / Pacote | Papel Técnico | Observação de Segurança / Licença |
| :--- | :--- | :--- | :--- |
| `kage-mod-voice-studio` | `ort` | Execução de `kokoro-onnx` na Camada A sem Python | Apache-2.0 / MIT |
| `kage-mod-voice-studio` | `reqwest` (rustls) | Cliente HTTP loopback para Sidecar `uv` + Remote/Cloud APIs | Evita OpenSSL de sistema no modo portátil |
| `kage-mod-voice-studio` | `symphonia` | Decodificação WAV/FLAC/MP3/OGG no mixer de Timeline | Rust puro, zero C-ABI para decode |
| `kage-mod-voice-studio` | `rubato` | Reamostragem sinc de alta qualidade para taxa mestre | MIT |
| `kage-mod-voice-studio` | `hound` | Leitura/escrita rápida de clipes WAV intermediários | Apache-2.0 |
| `kage-mod-voice-studio` | `mp3lame-encoder` + `id3` | Exportação MP3 + frames de capítulo `CHAP`/`CTOC` | Alternativa LGPL-free via `ffmpeg` opcional |
| `kage-mod-voice-studio` | `blake3` + `sha2` | Hash de cache de clipes e verificação de `uv`/modelos | Apache-2.0 / MIT |
| `kage-mod-dictation` | `global-hotkey` | Registro cross-platform de `DictationConfig.hotkey` | Integrável ao `apps/desktop` (Tauri plugin ou crate direta) |
| `kage-mod-dictation` | `arboard` *(+ `objc2`/AppKit no macOS)* | Snapshot/escrita/restauração de clipboard + `IsSecureEventInputEnabled` | No macOS usar `NSPasteboard.changeCount` e `CGEvent` |
| `kage-mod-mcp` | `rmcp` + `rmcp-macros` | Servidor MCP oficial (`stdio` + Streamable HTTP) | SDK oficial Rust MCP; evita `stdout` para logs |
| `kage-mod-mcp` | `axum` + `tower-http` | API OpenAI-compatível `/v1/audio/speech` + `/v1/profiles/*` | Middleware de `Host`, `Origin`, limite de corpo e Bearer |
| `kage-mod-mcp` | `schemars` | Geração automática de JSON Schema para Tools MCP | Compatível com `rmcp` |

---

### 4.3 Plano de Verificação e Checklist de Testes

1. **Verificação da Fronteira Hexagonal (Obrigatória em todo commit):**
   - `cargo test -p 'kage-core-*'` (ou `just test-core`) deve compilar e passar sem nenhuma dependência de `kage-mod-voice-studio`, `kage-mod-dictation`, `kage-mod-mcp`, `ort` TTS, `axum`, `rmcp` ou Python.
2. **Testes Unitários e de Contrato (`kage-mod-voice-studio`):**
   - Serialização/desserialização retrocompatível de `VoiceProfile` e `StoryTrackSegment` (JSON mínimo com 4–5 campos vs JSON completo v1).
   - Máquina de estados do `SidecarSupervisor` (handshake válido no `stdout`, falha por token ausente, timeout de startup, prevenção de kill enquanto `active_leases > 0`, kill após `idle_shutdown`).
   - Rejeição de `RemoteOrCloudApi` quando `PrivacyProfile::AirGappedLocalOnly` estiver ativo; proibição de fallback silencioso de voz clonada para voz genérica sem `allow_fallback_generic_voice = true`.
   - Validação do parser de roteiro Markdown (`**Host A:**`, `[pause:500ms]`, `# Capítulo`) gerando `StoryTrackSegment`s e `StoryChapter`s determinísticos.
   - Cache incremental por `clip_hash`: alterar 1 segmento re-sintetiza apenas `1` de `N` clipes.
3. **Testes de Áudio e Exportação:**
   - Teste determinístico de mixagem (`rubato` 24 kHz → 44.1 kHz + cálculo de envelope de *ducking* comprovando atenuação na `MusicBed` durante voz e retorno pós-`release_ms` + pico máximo `<= -1.0 dBTP`).
   - Validação de frames `CHAP`/`CTOC` em arquivo `.mp3` gerado via leitor `id3` em teste de integração.
   - Validação de átomos `chpl` e faixa `tx3g` em `.m4b` gerado (quando encoder AAC estiver disponível no host de teste).
4. **Testes de Ditado (`kage-mod-dictation`):**
   - `capture_mode_for_dictation()` retorna sempre `CaptureMode::MicOnly`.
   - Mock de `TextInsertionAdapter`: verifica que `SecureInputActive` aborta `send_paste_shortcut()` e **não** sobrescreve clipboard; verifica que `restore_clipboard = true` restaura o snapshot apenas após `paste_settle_ms` e somente se `platform_change_count` não divergiu.
   - Teste de integração simulando falha TCC (`is_absolute_silence`) devolvendo erro acionável sem travar.
5. **Testes de API Local & MCP (`kage-mod-mcp`):**
   - Rejeição de `bind_addr` `0.0.0.0:17495` quando `allow_non_loopback = false` ou `auth_token` ausente.
   - Rejeição de header `Host` malicioso (proteção contra DNS Rebinding) e CORS não permitido.
   - Testes end-to-end contra servidor `axum` em memória (`oneshot`) para `POST /v1/audio/speech`, `POST /v1/profiles/clone` (inclusive proteção contra *path traversal* fora de `WorkspacePaths::root_dir`) e `POST /v1/profiles/design`.
   - Teste de protocolo MCP via `rmcp` in-memory transport listando todas as 10 Tools e 5 Resources e executando `kage_search_transcripts` e `voice_list_profiles`.

---

### 4.4 Riscos, Limitações Conhecidas e Gatilhos de Revisão

| Risco / Limitação | Probabilidade | Impacto | Mitigação Verificável |
| :--- | :--- | :--- | :--- |
| **Contenção de RAM/VRAM entre STT/LLM e Voice Studio (16 GB Mac)** | Alta | Alto | Cache LRU de no máximo `1` modelo TTS no sidecar; auto-unload antes de rodar resumo LLM local pesado; `idle_shutdown` configurável (default 15m); `EmbeddedOnnx` como opção ultraleve. |
| **Cold-start do Sidecar Python (2–8s)** | Média | Médio | UI exibe estado `WarmingUp` explícito ao abrir a aba Voice Studio; aquece o sidecar em background ao abrir a aba (não no boot do app); `EmbeddedOnnx` atende chamadas instantâneas. |
| **Quebra de API/dependências no ecossistema Python TTS (Qwen3/Chatterbox/OmniVoice)** | Média | Médio | `uv.lock` pinado com hashes por plataforma; adapters isolados em `server/app/engines/`; rollback imediato removendo `_system/runtimes/voice-studio/`. |
| **Permissão Accessibility revogada ou `SecureInput` ativo no ditado** | Média | Médio | Assinatura persistente *self-signed* (`ADR-0003`); verificação de `IsSecureEventInputEnabled()`; fallback para manter texto no clipboard sem perder o ditado. |
| **Codificação M4B/AAC sem FFmpeg fora do macOS** | Média | Baixo | No macOS usa `AudioToolbox` nativo; no Windows/Linux usa `ffmpeg` opcional ou exporta nativamente MP3 com capítulos (`CHAP`/`CTOC`) + WAV/FLAC sem quebrar o app portátil. |
| **Qualidade degradada na clonagem com áudio ruidoso/muito curto** | Média | Médio | `kage-core-vad` valida mínimo de 3s de fala líquida e alerta para duração ideal de 6–15s; `reference_transcript` via `kage-core-stt` fica editável antes da clonagem. |
| **Risco ético/legal de clonagem de terceiros ou licenças não-comerciais de pesos** | Baixa *(uso pessoal)* | Médio | Metadado `consent_confirmed` obrigatório no perfil; aviso de licença por modelo exibido antes do download em `pull-model`; bloqueio de envio biométrico para cloud sob `AirGappedLocalOnly`. |

**Gatilhos de Revisão (*Review Triggers*):**
1. Lançamento de suporte maduro e *drop-in* em Rust puro (`candle` / `burn` / `ort`) para modelos da classe Qwen3-TTS / Chatterbox com paridade MLX/CUDA — permite eliminar gradualmente a Camada B (`uv` sidecar).
2. Alteração no protocolo `rmcp` (`0.8+` → `1.0`) ou na especificação oficial de MCP Streamable HTTP / OpenAI Audio Speech streaming.
3. Adoção da decisão em ADR formal (`ADR-0004: Voice Studio 3-Tier Runtime & uv Sidecar Isolation`) após revisão desta RFC pelo mantenedor.

#### 4.5 Alinhamento de Configuração (`config/kage-koe.example.toml`)
Extensão retrocompatível da seção `[voice_studio]` já presente em [`config/kage-koe.example.toml`](../../config/kage-koe.example.toml) somada às seções `[dictation]` e `[mcp]`:

```toml
[voice_studio]
embedded_onnx_enabled = true
sidecar_enabled = false
sidecar_idle_shutdown_minutes = 15
sidecar_url = "http://127.0.0.1:17493" # ou "auto" para porta efêmera via handshake
default_tier = "EmbeddedOnnx"
allow_remote_lan_bridge = false

[dictation]
hotkey = "Alt+Space"
trigger_mode = "Toggle"                # Toggle | PushToTalk
auto_paste = true
restore_clipboard = true
auto_stop_silence_ms = 1800
paste_settle_ms = 120

[mcp]
bind_addr = "127.0.0.1:17495"
enable_mcp_stdio = true
enable_openai_compat_http = true
enable_mcp_streamable_http = true
require_bearer_token = true
```

---

## 5. Registro de Revisão e Próximos Passos

### 5.1 Pareceres de Revisão *(Separados das Respostas do Autor)*
- *Aguardando revisão do mantenedor e auditoria de fronteira hexagonal (`the-architect-s-lens` / `the-ironclad`).*

### 5.2 Respostas do Autor
- *Nenhuma observação registrada até o momento.*

### 5.3 Critério de Aceitação
- Esta RFC permanece em `Status: Draft` até que o mantenedor aprove explicitamente a direção (Alternativa C). Após a aprovação:
  1. Atualizar `Status` para `Accepted`;
  2. Gerar diagrama editável em `docs/architecture/diagrams/03-voice-studio.excalidraw`;
  3. Registrar a decisão formal em `docs/adrs/0004-voice-studio-3tier-uv-sidecar.md`.
