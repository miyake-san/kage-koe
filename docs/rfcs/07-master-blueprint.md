# RFC 07 — Master Architecture Blueprint & Roadmap Executável

- **Status:** Draft *(decisões da §6.1 e §6.1.2 aceitas; ADRs 0004–0008 registrados; Marco 0 fatias 1–2 concluídas; errata de consistência e referências web aplicadas em 2026-12-06; pendente: diagramas em `docs/architecture/diagrams/`)*
- **Data:** 2026-12-04 *(atualizada em 2026-12-06)*
- **Crates / Componentes:** Workspace Completo (`crates/core/*`, `crates/modules/*`, `apps/desktop`, `native/macos-bridge`)
- **ADRs Relacionados:** [ADR-0001](../adrs/0001-rust-tauri-hexagonal-core.md), [ADR-0002](../adrs/0002-macos-core-audio-tap-and-stealth.md), [ADR-0003](../adrs/0003-self-signed-local-codesign-tcc.md), [ADR-0004](../adrs/0004-cli-split-and-swiftpm-partitioning.md), [ADR-0005](../adrs/0005-unified-sqlite-single-writer-opt-in-encryption.md), [ADR-0006](../adrs/0006-unified-model-router-and-worker-isolation.md), [ADR-0007](../adrs/0007-pure-rust-document-pipeline-and-hybrid-scheduler.md), [ADR-0008](../adrs/0008-hybrid-calendar-integration.md), [ADR-0009](../adrs/0009-competitive-benchmark-and-feature-coverage.md)
- **Documento Mestre:** [00-master-architecture-report.md](../architecture/00-master-architecture-report.md)
- **Especificações Consolidadas:** [RFC 01](01-audio-stealth.md), [RFC 02](02-stt-diarization-router.md), [RFC 03](03-voice-studio-voicebox.md), [RFC 04](04-storage-templates-converter-scheduler.md), [RFC 05](05-calendar-integrations.md), [RFC 06](06-build-packaging-security.md), [Prompt 07](07-master-consolidator.prompt.md)

---

## Sumário Executivo da Consolidação

Esta RFC consolida as seis especificações modulares (`RFC 01` a `RFC 06`) e audita o estado atual do repositório `kage-koe` (影声) contra as invariantes de [AGENTS.md](../../AGENTS.md) e dos ADRs `0001..0003`. O resultado é o **Blueprint Arquitetural Canônico** e o **Plano de Execução Incremental (Marcos 0 a 4)** prontos para implementação direta sem ambiguidades entre crates, tabelas SQL, contratos C-ABI, rotas IPC ou pipelines de build.

Os principais pontos resolvidos nesta consolidação são:
1. **Isolamento absoluto do Anel Interno (`crates/core/*`):** Remoção da dívida arquitetural do stub `kage-core-cli` (`run-scheduled-exports`), cisão do `Package.swift` monolítico em 4 targets SwiftPM independentes (`KageMacAudio`, `KageMacSpeech`, `KageMacStealth`, `KageMacCalendar` + base `KageMacFFI`), eliminação de `rusqlite` direto em módulos externos e separação rígida entre CLI do Core (`kage-core`) e CLI composta do Anel Externo (`apps/cli` -> `kage`).
2. **Unificação de Concorrência, Filas e Armazenamento:** Resolução da colisão entre `router_jobs` (`RFC 02`) e `durable_jobs` (`RFC 04`) mantendo `kage_core_router::DurableJobQueue` (`router_jobs`) separado de `kage_core_storage::PipelineJobQueue` (`pipeline_jobs`), centralização de todas as escritas SQLite em `_system/index.sqlite` atrás de um ator escritor único em `kage-core-storage`, e separação entre `WorkspacePaths` (`~/Meetings`) e `AppRuntimeDirs` (`~/Library/Application Support/...` vs encapsulamento em modo portátil).
3. **Contrato Único de Eventos, Comandos e Segredos:** Consolidação de todas as extensões propostas para `CoreEvent` e `CoreCommand` em `kage-core-bus` com 100% de retrocompatibilidade com os 5 variantes existentes, além da unificação de `SecretStore` (`RFC 05`) e `SecretVault` (`RFC 06`) em uma única porta `SecretVault`.

---

## 1. Auditoria de Acoplamento & Resolução de Conflitos

### 1.1 Auditoria de Fronteira Hexagonal (Estado Atual vs. RFCs 01–06)

Conforme [AGENTS.md](../../AGENTS.md) §2 e [ADR-0001](../adrs/0001-rust-tauri-hexagonal-core.md), nenhuma crate em `crates/core/*` pode depender de `crates/modules/*`, `tauri`, UI, `minijinja`, `typst`, `docx-rs`, clientes de calendário, Voice Studio ou Python, devendo compilar e passar testes isoladamente via `cargo test -p 'kage-core-*'` (`just test-core`).

| Crate / Componente | Anel | Dependências Observadas no Stub Atual | Dependências Propostas nas RFCs 01–06 | Veredito de Auditoria | Ação Corretiva Obrigatória |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`kage-core-bus`** | Interno | `chrono`, `serde`, `tokio`, `uuid` | Mesmas + `zeroize` (se abrigar `SecretVault`/`RedactedSecret`) | **Conforme** | Manter zero dependências internas; consolidar `CoreCommand` + extensões `CoreEvent`. |
| **`kage-core-audio`** | Interno | `kage-core-bus`, `rtrb`, `rubato`, `serde`, `thiserror` *(trait de backend síncrona: sem `async-trait`/`tokio`; FLAC fica em `kage-core-storage`)* | Mesmas + `audiopus`/`ogg` (feature `opus-recording`), `windows`/`pipewire`/`libpulse-binding`, `KageMacAudio` (feature `macos-process-tap`) | **Conforme (implementado no Marco 0, fatia 3 parcial)** | Manter `KageMacAudio` atrás da feature `macos-process-tap`; zero `AppKit` / `app-stealth`. |
| **`kage-core-vad`** | Interno | `thiserror` | `ort`, `ndarray`, `kage-core-bus`, `serde`, `tracing` | **Conforme (atenção Hardened Runtime)** | `ort` no macOS não pode carregar dylib de pasta gravável sem Library Validation; empacotar `libonnxruntime.dylib` assinado em `Frameworks/` ou link estático. |
| **`kage-core-router`** | Interno | `serde`, `thiserror` *(`CircuitBreaker` com sonda RAII + cooldown por tipo de falha implementado em 2026-12-06)* | `async-trait`, `chrono`, `serde`, `thiserror`, `tokio`, `tracing`, `uuid` | **Conforme** | **Proibido** importar `rusqlite` ou `reqwest`; define `DurableJobQueue` e `RoutedProvider`. |
| **`kage-core-stt`** | Interno | `async-trait`, `kage-core-bus`, `kage-core-router`, `serde`, `thiserror` | `kage-core-vad`, `tokio` (`process`/`io`), `reqwest` (`rustls-tls`, feature `cloud`), `tokio-tungstenite`, `sha2`, `KageMacSpeech` (feature `macos-apple-speech`) | **Conforme** | Linkar **somente** `KageMacSpeech` via feature opcional; receber `models_dir: PathBuf` por parâmetro (sem depender de `kage-core-storage`); `whisper-rs`/`sherpa-rs` ficam em `kage-worker-stt`. |
| **`kage-worker-stt`** | Interno (Binário Isolado) | *(Previsto p/ Marco 1)* | `whisper-rs`, `sherpa-rs`/`ort`, `serde_json`, `tokio`, `kage-core-bus` | **Conforme** | Processo filho isolado via IPC binário `stdin`/`stdout` (zero portas TCP, zero Tauri/UI); empacotado em `Contents/Helpers/`. |
| **`kage-core-diarization`** | Interno | `async-trait`, `serde`, `thiserror`, `uuid` | `kage-core-bus`, `ort`, `ndarray` (ou delegação ao worker isolado per `ADR-0006`) | **Conforme** | Recebe participantes via `SessionMetadata.attendees` / `SpeakerHint`; define trait `VoiceprintStore` implementada em `kage-core-storage`; modelos ONNX pesados seguem política de unload/isolamento do `ADR-0006`. |
| **`kage-core-storage`** | Interno | `async-trait`, `chrono`, `kage-core-bus`, `rusqlite` (`bundled`), `sha2`, `serde`, `serde_json`, `thiserror`, `tokio`, `uuid`, `flacenc` + `claxon` (WAV → FLAC verificado) | Mesmas + `kage-core-router`, `kage-core-diarization`, `sqlite-vec`, `fs2`, `age` (feature), `zeroize`, `keyring` | **Conforme (implementado no Marco 0, fatias 1 e 3)** | Centraliza o único driver `rusqlite` (SQLCipher opt-in) do workspace e implementa `DurableJobQueue` + `VoiceprintStore` + `PipelineJobQueue`. |
| **`kage-core-cli`** (`kage-core`) | Interno | `clap`, `kage-core-storage`, `serde`, `serde_json`, `tokio`, `chrono`, `thiserror`, `uuid`, `kage-core-audio`/`-bus`/`-stt`/`-vad` *(`record` na fatia 4; ponte Swift e `kage-core-router` só com a feature `macos-live`)* | `clap`, todas as `kage-core-*` | **Conforme (corrigido no Marco 0, fatia 1)** | Placeholder `"run-scheduled-exports"` já removido de [`main.rs`](../../crates/core/kage-core-cli/src/main.rs); restrito a `record`, `transcribe`, `sessions`, `search`, `status`, `doctor`, `models`. |
| **`native/macos-bridge`** | Ponte OS | Particionado em `KageMacFFI` (C) + `KageMacAudio`, `KageMacSpeech`, `KageMacStealth`, `KageMacCalendar` | Mesmo particionamento (+ `KageMacMedia` opcional no Marco 4) | **Conforme (particionado no Marco 0, fatia 2)** | Manter `verify-boundaries` validando que `KageMacFFI`/`KageMacAudio`/`KageMacSpeech` nunca importam `AppKit` ou `EventKit`. |
| **`kage-mod-summarizer`** | Externo | `async-trait`, `kage-core-bus`, `kage-core-router`, `serde` | `kage-core-storage`, `minijinja`, `serde_yml`, `reqwest`, `sha2` | **Conforme** | Reutiliza `kage-core-router`; nunca importa `typst`/`docx-rs`. |
| **`kage-mod-converter`** | Externo | `serde`, `thiserror` | `comrak`, `typst`, `typst-pdf`, `docx-rs`, `serde_yml` | **Conforme** | Pure Rust sem rede e sem dependência do Core ou Tauri. |
| **`kage-mod-scheduler`** | Externo | `async-trait`, `chrono`, `kage-core-storage`, `kage-mod-converter`, `serde`, `thiserror`, `uuid` | `croner`, `chrono-tz`, `sha2`, `zip`, `fs2`, `reqwest`, `russh`, `russh-sftp`, `kage-core-bus` | **Conforme** | Usa `SecretVault` compartilhado e conexão SQLite de `kage-core-storage`. |
| **`kage-mod-calendar`** | Externo | `async-trait`, `chrono`, `serde`, `thiserror` | `kage-core-bus`, `kage-core-storage`, `reqwest`, `rrule`, `chrono-tz`, `icalendar`, `quick-xml`, `notify`, `KageMacCalendar` (macOS) | **RESSALVA DE SQLITE (RFC 05)** | RFC 05 propôs dependência direta de `rusqlite`. **Proibido:** deve consumir o handle/migrations de `kage-core-storage` para evitar conflito de features `bundled` vs `sqlcipher` e manter ator escritor único. |
| **`kage-mod-voice-studio`** | Externo | `async-trait`, `kage-core-stt`, `serde`, `thiserror`, `uuid` | `kage-core-audio`, `kage-core-vad`, `kage-core-router`, `kage-core-storage`, `kage-core-bus`, `ort`, `reqwest`, `symphonia`, `rubato`, `hound`, `id3`, `mp3lame-encoder`, `blake3` | **Conforme** | Comunica com `kage-mod-summarizer` somente via trait de porta `PodcastScriptGenerator` (adaptada em `apps/desktop` / `apps/cli`). |
| **`kage-mod-dictation`** | Externo | `kage-core-audio`, `kage-core-bus`, `kage-core-stt`, `serde` | `kage-core-vad`, `kage-core-router`, `global-hotkey`, `arboard` | **Conforme** | Reutiliza `CaptureMode::MicOnly` sem criar diretórios em `recordings/`. |
| **`kage-mod-mcp`** | Externo | `kage-core-storage`, `serde` | `kage-core-bus`, `kage-mod-summarizer`, `kage-mod-voice-studio`, `axum`, `tower-http`, `rmcp`, `schemars` | **Conforme** | Driving adapter para API OpenAI-compatível e MCP (`stdio` / Streamable HTTP). |
| **`apps/cli`** (`kage`) | Externo (Novo) | *(Inexistente no workspace atual)* | `clap`, `tokio`, `kage-core-*`, todos `kage-mod-*` | **Necessário** | Resolve conflito entre `kage-core` e `run-scheduled-exports` / `mcp stdio` / `voice` / `convert` / `summarize`. |
| **`apps/desktop`** (`kage-koe-desktop`) | Externo (`exclude` atual) | `kage-core-bus`, `kage-core-storage`, `serde`, `serde_json`, `tauri` | Todos `crates/core/*`, `crates/modules/*`, `KageMacStealth` (macOS), `tauri-plugin-global-shortcut`, `windows` (Win) | **Conforme** | Mantido em `[workspace].exclude` até inicialização do `ui/dist` no Marco 1, ou compilado explicitamente via `just build-macos`. |

---

### 1.2 Resolução Explícita de Divergências entre RFCs 01–06

#### 1.2.1 Crates, Versões Canônicas e Feature Flags
| Domínio | Divergência / Opção nas RFCs | Decisão Canônica Travada | Crate / Versão & Features | Justificativa Arquitetural |
| :--- | :--- | :--- | :--- | :--- |
| **Ring Buffer RT** | `rtrb` (RFC 01) vs menção conceitual a `ringbuf` | **`rtrb`** | `rtrb = "0.3"` | API `write_chunk_uninit` garante zero alocação e semântica SPSC wait-free em callbacks Core Audio / WASAPI / PipeWire. |
| **Parser Markdown** | `comrak` vs `pulldown-cmark` (Report §6.3 e Prompt 04) | **`comrak`** | `comrak = "0.35"` | Suporte nativo em único pass a GFM tables, tasklists, footnotes, YAML frontmatter e callouts (`> [!NOTE]`). |
| **Parser YAML** | `serde_yml` (RFC 04) vs legado `serde_yaml` | **`serde_yml`** | `serde_yml = "0.0.12"` | `serde_yaml` foi arquivado upstream; `serde_yml` mantém compatibilidade serde sem aviso de deprecação. |
| **Cron & Fusos** | Expressões cron (RFC 04) + fusos Windows/IANA (RFC 05) | **`croner` + `chrono-tz`** | `croner = "2"`, `chrono-tz = "0.10"` | `croner` calcula ocorrências DST-aware com `chrono-tz`, unificando scheduler e expansão `rrule` de calendários. |
| **Cliente HTTP / WS** | `reqwest` em RFCs 02, 03, 04, 05 (OpenSSL vs Rustls) | **`reqwest` + `rustls-tls`** | `reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "json", "stream", "multipart"] }`, `tokio-tungstenite = { version = "0.26", features = ["rustls-tls-webpki-roots"] }` | Elimina dependência dinâmica de `libssl`/`libcrypto` no Linux/Windows e preserva binário portátil. |
| **SQLite & Cifra** | `rusqlite` `bundled` (RFC 04/05) vs `bundled-sqlcipher-vendored-openssl` (RFC 06) | **Unificação única em `kage-core-storage`** | `rusqlite = { version = "0.32", features = ["bundled"] }` (ou `bundled-sqlcipher-vendored-openssl` via feature `encrypted-db`), `sqlite-vec = "0.1"` | Impede colisão de `libsqlite3-sys` no Cargo e erro de leitura entre driver claro e SQLCipher; `kage-mod-calendar` usa conexão gerida por `kage-core-storage`. |
| **ONNX Runtime** | `ort` com `load-dynamic` (RFC 01) vs Library Validation Hardened Runtime (RFC 06) | **`ort` em `Frameworks/` assinados ou estático** | `ort = { version = "2.0.0-rc.9", default-features = false, features = ["ndarray", "load-dynamic"] }`, `ndarray = "0.16"` | No macOS, `load-dynamic` aponta apenas para `@executable_path/../Frameworks/libonnxruntime.dylib` assinado inside-out com `KageKoe Local Dev`. |
| **Cofre de Segredos** | `SecretStore` XChaCha20 (`calendar_secrets.enc`, RFC 05) vs `SecretVault` `age` (`secrets.vault.age`, RFC 06) | **`SecretVault` único** | `keyring = "3"`, `age = "0.11"`, `zeroize = { version = "1.8", features = ["derive"] }` | Um único cofre (`dev.miyake.kagekoe` no Keyring ou `_system/secrets.vault.age` no modo portátil) guarda API keys, tokens OAuth, senhas CalDAV/S3 e chaves SQLCipher/`age`. |
| **Codecs Áudio** | `audiopus` CMake no Win (RFC 01), `mp3lame-encoder` LGPL (RFC 03), `WAV` vs `FLAC` (§6.1.2) | **WAV RT + FLAC padrão (`flacenc`) + features opcionais** | Gravação RT em WAV PCM 16-bit (`audio.wav.part`, zero CMake/CPU RT), conversão pós-sessão para **`audio.flac`** via [`flacenc`](https://docs.rs/flacenc); `audiopus = "0.3"` (`opus-recording`), `ogg = "0.9"`, `hound = "3.5"`, `rubato = "0.16"`, `symphonia = "0.5"`, `id3 = "1"`, `mp3lame-encoder = "0.2"` (`mp3-lame`) | Elimina CMake/libopus no Core padrão (Marco 0), garante captura lossless sem perdas para reprocessamento STT e desacopla M4B/AAC para `AudioToolbox` (macOS) ou `ffmpeg` CLI opcional. |
| **SFTP / ZIP / MCP** | `russh` vs `ssh2`; `rmcp` + `axum` | **Pure Rust async** | `russh = "0.48"`, `russh-sftp = "2.0"`, `zip = "2.2"`, `fs2 = "0.4"`, `axum = "0.8"`, `tower-http = "0.6"`, `rmcp = "0.1"`, `schemars = "0.8"` | Evita `libssh2` em C, mantém lock cross-process POSIX/Win (`fs2`) e expõe MCP tipado via SDK oficial `rmcp`. |

#### 1.2.2 Reconciliação de Tabelas SQL e Migrações em `_system/index.sqlite`
As RFCs 02, 04, 05 e o Prompt 07 apresentaram quatro sobreposições de schema que são resolvidas abaixo:

1. **Migrações por Componente (`schema_migrations` vs `calendar_schema_migrations`):**
   - RFC 04 definiu `schema_migrations(version INTEGER PRIMARY KEY, ...)`; RFC 05 definiu `calendar_schema_migrations`.
   - **Resolução:** Tabela única **`schema_migrations (component TEXT NOT NULL, version INTEGER NOT NULL, name TEXT NOT NULL, applied_at TEXT NOT NULL, PRIMARY KEY (component, version))`**. Cada componente (`core_storage`, `mod_calendar`, `mod_voice_studio`) registra suas migrações versionadas de forma isolada através do ator escritor de `kage-core-storage`.
2. **FTS5 e Vetores (`sessions_fts`, `segments_fts` / `transcript_fts`, `transcript_chunks_vec` / `transcript_vec`):**
   - RFC 04 propôs `sessions_fts` (busca por reunião) e `segments_fts` (busca por trecho/timestamp), além de `transcript_chunks_vec`.
   - **Resolução:** Padroniza-se **`sessions_fts`** (título + notas + resumo + transcrição agregada + participantes + tags) e renomeia-se `segments_fts` para **`transcript_fts`** (segmentos granulares com `session_id UNINDEXED` e `start_ms UNINDEXED`), e renomeia-se `transcript_chunks_vec` para **`transcript_vec`** (virtual table `vec0` ligada a `transcript_chunks.id`), todos com `tokenize = 'unicode61 remove_diacritics 2'`.
3. **Filas Duráveis (`router_jobs` da RFC 02 vs `durable_jobs` da RFC 04):**
   - RFC 02 definiu `trait DurableJobQueue` sobre `router_jobs` (`domain`, `idempotency_key`, `privacy_profile`, `payload_ref_json`, timestamps `INTEGER` epoch ms).
   - RFC 04 definiu outra `trait DurableJobQueue` sobre `durable_jobs` (`job_kind`, `dedupe_key`, `payload_json`, `priority`, timestamps `TEXT`).
   - **Resolução:** Elimina-se o conflito de nomes dividindo claramente as responsabilidades:
     - **`router_jobs`** + `kage_core_router::DurableJobQueue`: exclusiva para tentativas e retentativas de inferência do Model Router (`domain IN ('stt', 'llm', 'tts')`), implementada por `kage_core_storage::SqliteRouterJobQueue`.
     - **`pipeline_jobs`** + `kage_core_storage::PipelineJobQueue`: fila outbox pós-sessão para orquestração de tarefas compostas (`job_kind IN ('stt_reprocess', 'diarize_session', 'embed_session', 'summarize_session', 'convert_artifact')`).
4. **Calendário (`calendar_events` vs `calendar_events_cache`) e Voice Studio (`voice_profiles`, `stories`, `story_tracks`):**
   - Renomeia-se `calendar_events` (RFC 05) para **`calendar_events_cache`** para deixar inequívoco seu papel de cache descartável, preservando `calendar_sources`, `calendar_collections`, `calendar_event_attendees`, `calendar_event_sources_link` e `calendar_automation_state`.
   - Formalizam-se as tabelas espelho **`voice_profiles`**, **`stories`** e **`story_tracks`** no `_system/index.sqlite` para indexação instantânea dos arquivos JSON em `_system/voiceprints/profiles/` e `stories/<slug>/project.json` (RFC 03).

#### 1.2.3 Concorrência, `WorkspacePaths` vs `AppRuntimeDirs` e Configuração Canônica
- **Modelo de Concorrência SQLite (`kage-core-storage`):** 1 **Writer Actor** dedicado (`std::thread` + `tokio::sync::mpsc` com canal de resposta `oneshot`) + pool de 2–4 leitores `SQLITE_OPEN_READ_ONLY` em modo `WAL` (`busy_timeout = 5000`). **Todos** os módulos (`mod-calendar`, `mod-scheduler`, `mod-summarizer`, `mod-voice-studio`, `mod-mcp`) operam sobre esse único pool injetado por `kage-core-storage` — nunca abrindo conexões paralelas independentes ao arquivo `_system/index.sqlite`.
- **Variável de Ambiente Portátil (`KAGE_KOE_DATA_DIR` vs `APP_DATA_DIR`):** Fixa-se **`KAGE_KOE_DATA_DIR`** como única variável canônica (conforme implementado em `kage-core-cli` e `kage-core-storage`; atualizar a referência legada `APP_DATA_DIR` em `AGENTS.md` §1), mantendo a ordem de precedência: `KAGE_KOE_DATA_DIR` > `<effective_exe_dir>/portable.mode` > `<effective_exe_dir>/data` (se gravável e não-sistema, tratando `$APPIMAGE` no Linux e normalizando `.app/Contents/MacOS` no macOS) > modo `Installed`.
- **Separação `WorkspacePaths` vs `AppRuntimeDirs`:**
  - `WorkspacePaths` (portável / sincronizável): `recordings/`, `stories/`, `_system/index.sqlite`, `_system/models/`, `_system/templates/`, `_system/voiceprints/`.
  - `AppRuntimeDirs` (específico da máquina no modo `Installed`, encapsulado em `_system/` no modo `Portable`): `config_dir` (`config.toml`), `logs_dir`, `runtimes_dir` (sidecar `uv` + `.venv` de 1–5 GB, fora de `~/Meetings/` para não poluir iCloud/Obsidian), `locks_dir` (`scheduler.lock`), `cache_dir` e `portable_vault_path` (`secrets.vault.age`).
- **Configuração TOML Única (`config.toml`):** Unifica os blocos de [`config/kage-koe.example.toml`](../../config/kage-koe.example.toml) e RFC 02 §8.1 sob namespaces sem colisão: `[storage]` (`workspace_dir`, `audio_format = "flac"`), `[stealth]`, `[router.stt]`, `[router.llm]`, `[router.tts]`, `[router.circuit_breaker]`, `[router.retry]`, `[router.durable_queue]`, `[router.workers.stt]`, `[voice_studio]`, `[dictation]`, `[mcp]`, `[calendars]`, `[security.encryption]` (`mode = "confidential_only"`, `confidential_tags`), `[compliance]` e `[[scheduled_exports]]` (evoluindo para workflows na RFC 08).
- **Presets `SileroVadConfig` (RFC 01 vs RFC 02):** `SileroVadConfig::meeting_default()` (`pre_roll_ms = 300`, `min_speech_ms = 250`, `min_silence_ms = 700`, `max_segment_ms = 10_000`, reduzido de 25 s em 2026-12-10 para a transcrição ao vivo chegar mais rápido; ver §6.1.1) e `SileroVadConfig::dictation_default()` (`pre_roll_ms = 250`, `min_speech_ms = 200`, `min_silence_ms = 550`, `max_segment_ms = 20_000`).
- **Tauri & LaunchAgent (RFC 01 vs RFC 04 vs RFC 06):**
  - Janelas `main` e `hud` em `tauri.conf.json` (ambas com `visible: false`, `skipTaskbar: true`, `contentProtected: true`) + CSP estrita da RFC 06 (`media-src 'self' asset: https://asset.localhost blob:; connect-src 'self' ipc: http://ipc.localhost http://127.0.0.1:*;`) + `hardenedRuntime: true`.
  - `Info.plist` inclui `NSSupportsAutomaticTermination = false` e `NSSupportsSuddenTermination = false` além das 4 descrições TCC e `LSUIElement = true`.
  - `LaunchAgent` (`dev.miyake.kagekoe.exporter`) roda a cada **`300s` (5 min)** invocando `/Applications/KageKoe.app/Contents/MacOS/kage run-scheduled-exports --quiet` com logs em `~/Library/Logs/dev.miyake.kagekoe/` (nunca `/tmp`).

#### 1.2.4 Particionamento SwiftPM e Split Hexagonal das CLIs
- **`native/macos-bridge/Package.swift`:** Evolui do produto único `KageMacBridge` para 4 produtos estáticos públicos (`KageMacAudio`, `KageMacSpeech`, `KageMacStealth`, `KageMacCalendar`) + target base interno **em C** (`KageMacFFI`, usando somente `libc` — `kage_ffi.h` + `kage_ffi.c` — sem `Foundation` nem frameworks Apple, conforme §6.1.1 e `ADR-0004`). No Marco 4, exportação nativa AAC/M4B no macOS pode usar `KageMacMedia` (`AVFoundation`/`AudioToolbox`, linkado apenas por `kage-mod-voice-studio`).
- **CLIs (`kage-core` vs `kage`):**
  - `crates/core/kage-core-cli` -> binário **`kage-core`** (Anel Interno): apenas `record`, `transcribe`, `sessions`, `search`, `status`, `doctor`, `models`.
  - `apps/cli` (`kage-cli`) -> binário **`kage`** (Anel Externo, reconciliando nomes `kagekoe`, `kage-ctl` e `kage-cli` das RFCs 03/04/06): compõe `kage-core-*` + `kage-mod-*` e expõe `run-scheduled-exports`, `summarize`, `convert`, `schedule`, `calendar`, `voice`, `mcp`, `vault` e `dictation`.

### 1.3 ADRs Formalizados

As decisões consolidadas desta RFC estão formalizadas nos ADRs `0004`–`0008` em `docs/adrs/` (preservando `ADR-0001`–`0003` intactos):

| ADR | Título | Decisão Principal Formalizada |
| :--- | :--- | :--- |
| **[`ADR-0004`](../adrs/0004-cli-split-and-swiftpm-partitioning.md)** | Split de CLIs (`kage-core` vs `kage`) e Particionamento SwiftPM em 4 Targets | Separação binária de CLIs por anel hexagonal e targets Swift isolados (`KageMacAudio`, `KageMacSpeech`, `KageMacStealth`, `KageMacCalendar` sobre `KageMacFFI` em C) para impedir `AppKit`/`EventKit` no Core. |
| **[`ADR-0005`](../adrs/0005-unified-sqlite-single-writer-opt-in-encryption.md)** | Schema SQLite Unificado, Ator Escritor Único e Criptografia Opt-In (`confidential_only`) | Ownership único de `_system/index.sqlite` em `kage-core-storage`, reconciliação `router_jobs` vs `pipeline_jobs`, `AppRuntimeDirs` separado de `WorkspacePaths`, e cifragem streaming `age` + `SecretVault`. |
| **[`ADR-0006`](../adrs/0006-unified-model-router-and-worker-isolation.md)** | Model Router Unificado (`DurableJobQueue`) e Isolamento de Memória via Workers/Sidecar `uv` | Uso de `ResilientRouter` compartilhado por STT/LLM/TTS, `kage-worker-stt` via IPC binário e runtime Python `uv` sob demanda em `AppRuntimeDirs.runtimes_dir`. |
| **[`ADR-0007`](../adrs/0007-pure-rust-document-pipeline-and-hybrid-scheduler.md)** | Pipeline Conversor AST Pure-Rust (`comrak` + `typst` + `docx-rs`) e Agendador Híbrido | Eliminação de Pandoc/LaTeX/Chromium com `KageTypstWorld` offline/sandboxed + `croner` com catch-up e OS timers user-space. |
| **[`ADR-0008`](../adrs/0008-hybrid-calendar-integration.md)** | Integração Híbrida de Calendários (EventKit + OAuth PKCE BYO/CalDAV/ICS) | Deduplicação em 3 chaves, cache `calendar_events_cache` descartável, BYO Client ID, `language_hint` por calendário e automação via `CoreCommand`. |
| **[`ADR-0009`](../adrs/0009-competitive-benchmark-and-feature-coverage.md)** | Benchmark Comparativo (TypeWhisper, VoiceInk, Voicebox, Humla, Anarlog) e Cobertura | Blocos **B1–B4** aprovados (clean-room) e manutenção de Tauri v2 + HUD Swift até gatilho na T51; C adiado pós-Marco 4; D rejeitado. *(Aceito em 2026-12-30.)* |

---

## 2. Arquitetura Unificada do Monorepo Cargo + Tauri + Swift

### 2.1 Árvore Canônica de Diretórios e Crates

```text
kage-koe/
├── Cargo.toml                                # Workspace root (Core + Módulos + apps/cli; apps/desktop excluído até UI build ou via --manifest-path)
├── Cargo.lock                                # Pinado e auditado (--locked em CI e releases)
├── rust-toolchain.toml                       # Toolchain mínima fixada (ex.: 1.83.0 + clippy + rustfmt)
├── justfile                                  # Receitas: test-core, verify-boundaries, check-swift, build-macos, package-macos-portable
├── .githooks/pre-commit                      # Bloqueio de chaves, >10 MiB, .agekey, .sqlite, .opus
├── config/
│   └── kage-koe.example.toml                 # Schema unificado de configuração
├── docs/
│   ├── adrs/                                 # ADR-0001..0003 (+ ADR-0004..0008 após aprovação)
│   ├── architecture/00-master-architecture-report.md
│   └── rfcs/01..07*.md
├── templates/                                # Templates de fábrica (copiados no bootstrap para WorkspacePaths.templates_dir se ausentes)
│   ├── summaries/                            # executive-minutes.md, one-on-one.md, technical-adr.md, daily-standup.md, discovery.md
│   └── pdf/                                  # executive-clean.typ, formal-minutes.typ, technical-spec.typ, minimal.typ
├── scripts/
│   ├── setup-macos-codesign.sh               # Certificado self-signed 'KageKoe Local Dev' (PKCS#12 -legacy + partition list + trustRoot)
│   └── install-macos.sh                      # Swap atômico em /Applications/KageKoe.app, assinatura inside-out, symlinks kage-core/kage, LaunchAgent
├── native/macos-bridge/
│   ├── Package.swift                         # Produtos: KageMacAudio, KageMacSpeech, KageMacStealth, KageMacCalendar (+ KageMacFFI interno)
│   ├── include/                              # kage_mac_audio.h (+ futuros kage_mac_speech.h, kage_mac_stealth.h, kage_mac_calendar.h)
│   └── Sources/
│       ├── KageMacFFI/                       # Alvo C puro (include/kage_ffi.h + kage_ffi.c, somente libc)
│       ├── KageMacAudio/                     # ProcessTapCapture.swift + InputDevices.swift (CoreAudio/AudioToolbox/AVFoundation)
│       ├── KageMacSpeech/                    # AppleSpeechEngine.swift (SpeechAnalyzer 26+ / SFSpeechRecognizer 14-15)
│       ├── KageMacStealth/                   # StealthWindow.swift (NSPanel, sharingType=.none, ScreenShareWatcher, NSStatusItem camaleão)
│       └── KageMacCalendar/                  # EventKitCalendar.swift (EKEventStore, EKEventStoreChanged)
├── crates/
│   ├── core/                                 # === ANEL INTERNO (cargo test -p 'kage-core-*') ===
│   │   ├── kage-core-bus/                    # CoreEvent, CoreCommand, EventBus, CommandBus, SecretVault trait, tipos de domínio
│   │   ├── kage-core-router/                 # ResilientRouter, RoutedProvider, CircuitBreaker, RetryPolicy, DurableJobQueue trait
│   │   ├── kage-core-vad/                    # SileroOnnxVad (ort), SpeechSegmenter (presets Reunião / Ditado)
│   │   ├── kage-core-audio/                  # LockFreeCaptureBackend (Mac Process Tap / WASAPI / PipeWire/PA), rtrb, rubato, DiskAudioWriter (.opus/.wav/.age), CrashRecovery
│   │   ├── kage-core-diarization/            # HybridDiarizer, SpeakerEmbedder (pyannote/WeSpeaker ONNX), VoiceprintStore trait, VoiceprintPolicy
│   │   ├── kage-core-stt/                    # SttProvider, StreamingSttProvider, KageMacSpeech FFI, WorkerSupervisor, Cloud BYOK, ModelManager
│   │   ├── kage-core-storage/                # WorkspacePaths, AppRuntimeDirs, SqliteDb (writer actor + read pool + SQLCipher/vec0/FTS5), SqliteRouterJobQueue, SqliteVoiceprintStore, OsKeyringVault / PortableAgeVault
│   │   ├── kage-worker-stt/                  # Binário helper isolado (whisper-rs + sherpa-rs/ort) via framing binário stdin/stdout
│   │   └── kage-core-cli/                    # Binário 'kage-core' (record, transcribe, sessions, search, status, doctor, models)
│   └── modules/                              # === ANEL EXTERNO (Módulos Plugáveis) ===
│       ├── kage-mod-summarizer/              # Fusão Granola, map-reduce, templates MiniJinja + frontmatter YAML, LLM Router
│       ├── kage-mod-converter/               # comrak AST -> DocumentIr -> Typst PDF (KageTypstWorld) / docx-rs / HTML / TXT / SRT / VTT
│       ├── kage-mod-scheduler/               # croner + chrono-tz, catch-up, fs2 lock, SHA-256 incremental, Local/S3/SFTP/WebDAV/Webhook
│       ├── kage-mod-calendar/                # EventKit (KageMacCalendar), Google OAuth PKCE, Outlook Graph Delta, iCloud CalDAV, iCal .ics, MeetingAutomationEngine
│       ├── kage-mod-voice-studio/            # Tier A (Kokoro ONNX) / Tier B (uv SidecarSupervisor) / Tier C (Remote/Cloud), Timeline Mixer (symphonia/rubato/ducking/MP3/M4B)
│       ├── kage-mod-dictation/               # Hotkey global, SecureInput guard, clipboard snapshot/restore, MicOnly efêmero
│       └── kage-mod-mcp/                     # Axum OpenAI-compatível (/v1/audio/speech, /v1/profiles/*) + servidor MCP rmcp (stdio + Streamable HTTP)
└── apps/
    ├── cli/                                  # Binário 'kage' (Anel Externo): run-scheduled-exports, summarize, convert, schedule, calendar, voice, mcp, vault
    └── desktop/
        ├── ui/                               # Frontend React + TypeScript + Tiptap + Canvas Waveform Timeline
        └── src-tauri/                        # Binário 'KageKoe': ActivationPolicy::Accessory, KageMacStealth, tray, hotkeys, comandos/eventos IPC
```

### 2.2 Grafo de Dependências Permitido (DAG Hexagonal)

```mermaid
flowchart TD
    subgraph SwiftTargets ["Ponte Nativa macOS (native/macos-bridge)"]
        SFFI["KageMacFFI (C-ABI, libc)"]
        SAUD["KageMacAudio (CoreAudio, AVFoundation)"]
        SSPC["KageMacSpeech (Speech, AVFoundation)"]
        SCAL["KageMacCalendar (EventKit)"]
        SSTL["KageMacStealth (AppKit, CoreGraphics)"]
        SFFI --> SAUD
        SFFI --> SSPC
        SFFI --> SCAL
        SFFI --> SSTL
    end

    subgraph CoreRing ["ANEL INTERNO - crates/core/* (just test-core)"]
        BUS["kage-core-bus"]
        RTR["kage-core-router"]
        VAD["kage-core-vad"]
        AUD["kage-core-audio"]
        DIA["kage-core-diarization"]
        STT["kage-core-stt"]
        WRK["kage-worker-stt (Binario Helper)"]
        STO["kage-core-storage"]
        CCLI["kage-core-cli (Binario kage-core)"]

        BUS --> VAD
        BUS --> AUD
        BUS --> DIA
        BUS --> STT
        RTR --> STT
        VAD --> STT
        BUS --> STO
        RTR --> STO
        DIA --> STO

        AUD --> CCLI
        BUS --> CCLI
        VAD --> CCLI
        RTR --> CCLI
        STT --> CCLI
        DIA --> CCLI
        STO --> CCLI
    end

    subgraph OuterRing ["ANEL EXTERNO - crates/modules/* e apps/*"]
        SUM["kage-mod-summarizer"]
        CNV["kage-mod-converter"]
        SCH["kage-mod-scheduler"]
        CAL["kage-mod-calendar"]
        VST["kage-mod-voice-studio"]
        DIC["kage-mod-dictation"]
        MCP["kage-mod-mcp"]
        KCLI["apps/cli (Binario kage)"]
        DESK["apps/desktop (Tauri v2 KageKoe.app)"]
    end

    SAUD -. "cfg(macos)" .-> AUD
    SSPC -. "cfg(macos)" .-> STT
    STT -. "IPC stdin/stdout" .-> WRK
    SCAL -. "cfg(macos)" .-> CAL
    SSTL -. "cfg(macos)" .-> DESK

    BUS --> SUM
    RTR --> SUM
    STO --> SUM

    STO --> SCH
    CNV --> SCH
    BUS --> SCH

    BUS --> CAL
    STO --> CAL

    BUS --> VST
    AUD --> VST
    VAD --> VST
    RTR --> VST
    STT --> VST
    STO --> VST

    BUS --> DIC
    AUD --> DIC
    VAD --> DIC
    STT --> DIC
    RTR --> DIC

    BUS --> MCP
    STO --> MCP
    SUM --> MCP
    VST --> MCP

    CCLI -. "Zero acoplamento com OuterRing" .-> CoreRing
    SUM --> KCLI
    CNV --> KCLI
    SCH --> KCLI
    CAL --> KCLI
    VST --> KCLI
    MCP --> KCLI
    STO --> KCLI
    AUD --> KCLI
    STT --> KCLI

    SUM --> DESK
    CNV --> DESK
    SCH --> DESK
    CAL --> DESK
    VST --> DESK
    DIC --> DESK
    MCP --> DESK
    STO --> DESK
    AUD --> DESK
    STT --> DESK
    DIA --> DESK
    BUS --> DESK
```

**Prova de Isolamento (`just verify-boundaries`):**
- O subgrafo `CoreRing + KageMacFFI/KageMacAudio/KageMacSpeech` forma um DAG estritamente acíclico sem nenhuma aresta entrando a partir de `OuterRing`, `Tauri`, `AppKit` ou `EventKit`.
- Nenhuma crate em `crates/core/*` referencia `kage-mod-*`, `tauri`, `typst`, `docx-rs`, `comrak`, `minijinja` ou `axum`. Logo, `cargo test --locked -p 'kage-core-*'` compila e passa em qualquer plataforma mesmo quando `apps/desktop` está excluído.

### 2.3 Contrato Consolidado de `kage-core-bus` (`crates/core/kage-core-bus/src/lib.rs`)

Preserva todos os tipos e variantes originais (`SessionId`, `CaptureMode`, `AudioChannelSource`, `SessionMetadata`, `TranscriptSegment`, os 5 variantes iniciais de `CoreEvent` e `EventBus`) e consolida de forma retrocompatível `SpeakerHint`, `StopReason`, `CoreCommand`, `CommandBus` e a porta `SecretVault`.

```rust
use std::path::PathBuf;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;
use zeroize::Zeroizing;

/// Identificador único de uma sessão de captura/transcrição.
pub type SessionId = Uuid;

/// Modo de captura solicitado ao Core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureMode {
    /// Captura dual-track (microfone + áudio do sistema) para reuniões.
    MeetingDualTrack,
    /// Captura apenas do microfone (reutilizado por `kage-mod-dictation` e clonagem).
    MicOnly,
}

/// Origem física do áudio para diarização determinística ("Você" vs "Remoto").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioChannelSource {
    LocalMic,
    SystemAudio,
    Mixed,
}

/// Metadados contextuais (injetados por `kage-mod-calendar`, CLI ou UI).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionMetadata {
    pub title: Option<String>,
    pub calendar_event_id: Option<String>,
    pub attendees: Vec<String>,
    pub tags: Vec<String>,
    pub language_hint: Option<String>,
}

/// Dicas estruturadas de palestrantes esperados (derivadas de convite/UI sem vazar tipos de calendário).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeakerHint {
    pub display_name: String,
    pub email: Option<String>,
    pub is_self: bool,
}

/// Motivo explícito de encerramento de sessão.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    UserRequested,
    SustainedSilenceAutoStop,
    AppShutdown,
}

/// Segmento de transcrição emitido pelo Core.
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

/// Comandos imutáveis aceitos pelo orquestrador do Core (UI, Hotkeys, CLI ou kage-mod-calendar).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum CoreCommand {
    StartSession {
        command_id: Uuid,
        session_id: Option<SessionId>,
        mode: CaptureMode,
        persist_to_disk: bool,
        target_process_pids: Vec<u32>,
        metadata: SessionMetadata,
        hotwords: Vec<String>,
        speaker_hints: Vec<SpeakerHint>,
        auto_stop_eligible: bool,
        encrypt_session: Option<bool>,
    },
    StopSession {
        session_id: SessionId,
        reason: StopReason,
    },
    EnrichActiveSession {
        session_id: SessionId,
        metadata: SessionMetadata,
        hotwords: Vec<String>,
        speaker_hints: Vec<SpeakerHint>,
    },
    AddBookmark {
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
    },
}

/// Eventos imutáveis publicados pelo Core (os 5 primeiros preservam assinaturas originais intactas).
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
    // === Extensões consolidadas (RFCs 01, 02, 04, 05) ===
    AudioDeviceSwitched {
        session_id: SessionId,
        channel: AudioChannelSource,
        device_name: String,
        new_sample_rate_hz: u32,
    },
    AudioActivityHeartbeat {
        session_id: SessionId,
        elapsed_ms: u64,
        mic_speech_active: bool,
        system_speech_active: bool,
        sustained_system_silence_ms: u64,
        system_rms_db: f32,
    },
    BookmarkAdded {
        session_id: SessionId,
        timestamp_ms: u64,
        label: Option<String>,
    },
    NotesUpdated {
        session_id: SessionId,
        notes_path: PathBuf,
        content_sha256: String,
        updated_at: DateTime<Utc>,
    },
    StorageIndexed {
        session_id: SessionId,
        session_dir: PathBuf,
        segment_count: usize,
    },
    ModuleArtifactReady {
        session_id: SessionId,
        module: String,
        artifact_kind: String,
        path: PathBuf,
        content_sha256: String,
    },
    ModelAssetUpdated {
        model_id: String,
        engine: String,
        ready: bool,
    },
}

/// Barramento Pub/Sub em memória baseado em `tokio::sync::broadcast`.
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

    /// Envia o comando; se o orquestrador já encerrou, devolve o comando dentro do erro.
    pub async fn send(&self, cmd: CoreCommand) -> Result<(), CommandBusClosed> {
        self.tx
            .send(cmd)
            .await
            .map_err(|e| CommandBusClosed(Box::new(e.0)))
    }
}

/// O orquestrador do Core não está mais recebendo comandos; contém o comando não entregue.
#[derive(Debug, Error)]
#[error("barramento de comandos encerrado; comando não entregue")]
pub struct CommandBusClosed(pub Box<CoreCommand>);

// === Porta unificada de segredos (reconcilia SecretStore RFC 05 + SecretVault RFC 06) ===

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecretKey {
    SttApiKey(String),
    LlmApiKey(String),
    TtsApiKey(String),
    CalendarOAuthRefresh(String),
    ExportDestinationCred(String),
    SqlCipherMasterKeyHex,
    AgeIdentitySecret,
}

impl SecretKey {
    pub fn account_name(&self) -> String {
        match self {
            Self::SttApiKey(p) => format!("stt.{p}.api_key"),
            Self::LlmApiKey(p) => format!("llm.{p}.api_key"),
            Self::TtsApiKey(p) => format!("tts.{p}.api_key"),
            Self::CalendarOAuthRefresh(p) => format!("calendar.{p}.token"),
            Self::ExportDestinationCred(d) => format!("export.{d}.cred"),
            Self::SqlCipherMasterKeyHex => "crypto.sqlcipher.master_key".to_string(),
            Self::AgeIdentitySecret => "crypto.age.identity".to_string(),
        }
    }
}

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("segredo ausente no cofre: {0}")]
    NotFound(String),
    #[error("cofre portátil bloqueado; passphrase necessária")]
    Locked,
    #[error("falha no backend do cofre: {0}")]
    Backend(String),
}

#[derive(Clone)]
pub struct RedactedSecret(Zeroizing<String>);

impl RedactedSecret {
    pub fn new(raw: String) -> Self {
        Self(Zeroizing::new(raw))
    }

    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for RedactedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RedactedSecret([REDACTED])")
    }
}

#[async_trait]
pub trait SecretVault: Send + Sync {
    async fn get(&self, key: &SecretKey) -> Result<RedactedSecret, VaultError>;
    async fn set(&self, key: &SecretKey, value: &RedactedSecret) -> Result<(), VaultError>;
    async fn delete(&self, key: &SecretKey) -> Result<(), VaultError>;
}
```

### 2.4 Catálogo Completo de Comandos e Eventos IPC (Tauri v2 `apps/desktop`)

Toda interação entre o frontend React/TS e o sistema operacional atravessa comandos tipados `#[tauri::command]` (proibido `plugin-fs` aberto ou `plugin-shell` genérico). Caminhos recebidos da UI são sempre canonicalizados e verificados dentro de `WorkspacePaths::root_dir` (ou diretório explícito autorizado pelo diálogo nativo `open_dialog`).

#### A. Comandos Tauri (`#[tauri::command]`)

| Grupo | Comando IPC (`#[tauri::command]`) | Entrada Principal | Retorno / Comportamento |
| :--- | :--- | :--- | :--- |
| **Captura & Stealth** | `start_recording` | `{ mode, title?, attendees?, target_pids?, encrypt? }` | Envia `CoreCommand::StartSession`; retorna `SessionId`. |
| | `stop_recording` | `{ session_id }` | Envia `CoreCommand::StopSession`; retorna resumo do encerramento. |
| | `add_session_bookmark` | `{ session_id, timestamp_ms, label? }` | Registra marcador e emite `CoreEvent::BookmarkAdded`. |
| | `panic_hide` | `()` | Oculta imediatamente `main` e `hud` via `kage_stealth_panic_hide_all` (< 16 ms). |
| | `toggle_hud_window` | `{ visible: bool }` | Mostra/oculta `NSPanel` não-ativável (`sharingType = .none`) respeitando watcher de screen share. |
| | `get_runtime_permissions_status` | `()` | Checa status TCC (Mic, Speech, Calendar, Accessibility) + watchdog Audio Tap + `WDA_EXCLUDEFROMCAPTURE`. |
| **Sessões & Busca** | `list_sessions` | `{ limit, offset, tag?, calendar_event_id? }` | Lista sessões do `index.sqlite` com duração e artefatos presentes. |
| | `get_session_detail` | `{ session_id }` | Retorna `metadata.json`, `transcript.json`, `notes.md` (+ `notes_sha256`), `summary.md`. |
| | `search_sessions` | `{ query, mode: "fts" \| "hybrid", limit }` | Busca `< 1 ms` em `sessions_fts` / `transcript_fts` (+ RRF com `transcript_vec`). |
| | `save_manual_notes` | `{ session_id, markdown, expected_sha256? }` | Persiste `notes.md` atomicamente com detecção de conflito Obsidian e atualiza FTS5. |
| | `rename_session_speaker` | `{ session_id, old_label_or_cluster, new_display_name, save_voiceprint: bool }` | Atualiza `transcript.json`/`sessions` e opcionalmente confirma/salva perfil em `voiceprints`. |
| **STT, Router & Modelos** | `get_router_health` | `()` | Retorna `PrivacyProfile` ativo, estados `CircuitBreaker` (STT/LLM/TTS) e fila pendente em `router_jobs`. |
| | `set_privacy_profile` | `{ profile }` | Alterna `AirGappedLocalOnly` / `HybridWithLocalFallback` e persiste em `config.toml`. |
| | `list_models_catalog` | `()` | Lista modelos do manifesto (Whisper, Parakeet, Silero, Pyannote, Kokoro, Qwen3) e estado instalado/SHA-256. |
| | `download_model` | `{ model_id }` | Inicia download resumível para `.staging/` + validação SHA-256, emitindo progresso IPC. |
| | `delete_model` | `{ model_id }` | Remove pasta de `_system/models/<model_id>` liberando disco. |
| **Resumo, Conversão & Agenda** | `list_summary_templates` | `()` | Lê `_system/templates/summaries/*.md` e temas Typst disponíveis. |
| | `summarize_session` | `{ session_id, template_id, output_language?, force? }` | Executa `kage-mod-summarizer` (fusão Granola) e grava `summary.md` atomicamente. |
| | `convert_document` | `{ input_path?, markdown?, target_format, theme?, output_path? }` | Invoca `kage-mod-converter` (`PdfTypst`, `Docx`, `HtmlStandalone`, `PlainText`, `Srt`, `Vtt`). |
| | `list_export_jobs` / `upsert_export_job` / `trigger_export_now` | `{ job_spec }` / `{ job_id }` | Gerencia `export_jobs` em SQLite, valida `cron_expr` e registra/remove OS timer se solicitado. |
| **Calendário** | `list_calendar_sources` / `connect_calendar_source` | `{ kind, config }` | Solicita TCC EventKit (com janela ativa), abre fluxo OAuth PKCE ou valida CalDAV/ICS. |
| | `list_upcoming_meetings` | `{ from_utc, to_utc }` | Lê `calendar_events_cache` deduplicado com links e `SpeakerHint`s. |
| | `sync_calendars_now` | `{ source_id? }` | Dispara sync incremental imediato (`syncToken` / `deltaLink` / `ctag` / `ETag`). |
| **Voice Studio, Ditado & MCP** | `voice_list_profiles` / `voice_clone_profile` / `voice_design_profile` | `{ name, audio_path_or_record, transcript?, prompt?, consent_confirmed }` | Cria/lista perfis de voz (reutilizando `kage-core-audio` + `kage-core-vad` + `kage-core-stt` no clone). |
| | `voice_sidecar_control` | `{ action: "status" \| "install" \| "warmup" \| "unload" \| "uninstall" }` | Gerencia runtime `uv` em `AppRuntimeDirs.runtimes_dir` e memória VRAM/RAM. |
| | `voice_create_story_from_session` / `voice_render_story` | `{ session_id, style, host_profiles, format }` / `{ story_slug, format }` | Gera roteiro via `PodcastScriptGenerator`, grava `project.json`, renderiza clipes e mixa MP3/M4B. |
| | `get_dictation_and_mcp_status` / `update_dictation_config` | `{ config }` | Configura hotkey/trigger do ditado e estado do servidor local `127.0.0.1:17495` (`kage-mod-mcp`). |
| **Cofre & Segurança** | `vault_set_secret` / `vault_unlock_portable` / `vault_migrate_encryption` | `{ key_kind, id, secret }` / `{ passphrase }` / `{ target_mode }` | Grava segredos no `SecretVault` (sem nunca devolvê-los ao WebView!) ou migra SQLCipher/`age`. |

#### B. Eventos IPC Emitidos pelo Backend (`app.emit("kage://...", payload)`)

| Canal Tauri (`app.emit`) | Origem | Payload Resumido | Uso na Interface Stealth / UI |
| :--- | :--- | :--- | :--- |
| `kage://core-event` | Ponte direta de `EventBus` (`CoreEvent`) | Envelope JSON com `type` (`session_started`, `transcript_segment_ready`, `audio_silence_warning`, `session_completed`, `provider_failover`, etc.) | Atualiza HUD de legenda ao vivo, alerta silêncio TCC, atualiza lista de sessões. |
| `kage://stealth-state` | `app-stealth` / `ScreenShareWatcher` | `{ hidden_by_panic, screen_share_detected, hud_visible }` | Atualiza ícone camaleão da Menu Bar e suprime toast visual durante compartilhamento. |
| `kage://model-download-progress` | `ModelManager` / Sidecar installer | `{ model_id, stage, bytes_done, bytes_total, verifying_sha256 }` | Barra de progresso de download de modelos Whisper/Parakeet/Kokoro/`uv`. |
| `kage://calendar-meeting-prompt` | `MeetingAutomationEngine` | `{ dedup_fingerprint, title, meeting_url, starts_at, attendees }` | Sugere início discreto de gravação (suprimido em tela se `screen_share_detected`). |
| `kage://dictation-state` | `kage-mod-dictation` | `{ state: "listening" \| "transcribing" \| "copied_fallback" \| "secure_input_blocked", rms }` | Anima a mini-pílula não-ativável durante o ditado global. |
| `kage://voice-render-progress` | `kage-mod-voice-studio` | `{ story_slug, phase: "synthesizing" \| "mixing" \| "encoding", done, total, output_path? }` | Atualiza progresso da Timeline Multi-Track e liberação de `output.m4b`/`mp3`. |

---

## 3. Modelo de Dados Mestre

### 3.1 Convenções Globais do Banco `_system/index.sqlite`

1. **Conexão & PRAGMAs obrigatórios (na abertura de cada conexão do pool em `kage-core-storage`):**
   - `PRAGMA journal_mode = WAL;` ([SQLite WAL](https://sqlite.org/wal.html))
   - `PRAGMA synchronous = NORMAL;`
   - `PRAGMA foreign_keys = ON;`
   - `PRAGMA busy_timeout = 5000;`
   - `PRAGMA temp_store = MEMORY;`
   - `PRAGMA cache_size = -16384;`
   - `PRAGMA wal_autocheckpoint = 1000;`
   - *(Quando feature `encrypted-db` / [SQLCipher](https://www.zetetic.net/sqlcipher/sqlcipher-api/) ativa: executar imediatamente antes de qualquer query `PRAGMA key = "x'<64_hex_chars>'";` — wrapped em `Zeroizing<String>` — seguido de `PRAGMA cipher_page_size = 4096;` e asserção obrigatória de `PRAGMA cipher_version;` para impedir degradação silenciosa a driver plaintext. Nota: `PRAGMA kdf_iter` só se aplica a passphrases; chaves hex brutas de 256 bits `x'...'` pulam PBKDF2.)*
2. **Convenção Unificada de Timestamps:**
   - Campos de auditoria e exibição (`started_at`, `ended_at`, `created_at`, `updated_at`, `applied_at`, `last_run_at`, `next_run_at`): **RFC 3339 UTC `TEXT`** (`YYYY-MM-DDTHH:MM:SS.fffZ`).
   - Campos de janela temporal de alta frequência, leases e backoffs (`next_attempt_at_ms`, `lease_until_ms`, `starts_at_ms`, `ends_at_ms`, `recurrence_id_ms`, `last_seen_at_ms`): **`INTEGER` Unix epoch milliseconds** (`i64`).

### 3.2 Diagrama Entidade-Relacionamento Mestre (`_system/index.sqlite`)

```mermaid
erDiagram
    SESSIONS ||--o{ TRANSCRIPT_SEGMENTS : "possui"
    SESSIONS ||--o{ TRANSCRIPT_CHUNKS : "indexa_vetores"
    SESSIONS ||--o{ SUMMARIES : "gera"
    SESSIONS ||--o{ PIPELINE_JOBS : "dispara"
    SESSIONS ||--o{ EXPORT_ARTIFACT_HASHES : "rastreia"
    EXPORT_JOBS ||--o{ EXPORT_RUNS : "executa"
    EXPORT_JOBS ||--o{ EXPORT_ARTIFACT_HASHES : "deduplica"
    CALENDAR_SOURCES ||--o{ CALENDAR_COLLECTIONS : "contem"
    CALENDAR_COLLECTIONS ||--o{ CALENDAR_EVENTS_CACHE : "armazena"
    CALENDAR_EVENTS_CACHE ||--o{ CALENDAR_EVENT_ATTENDEES : "lista"
    CALENDAR_EVENTS_CACHE ||--o{ CALENDAR_EVENT_SOURCES_LINK : "consolida"
    CALENDAR_SOURCES ||--o{ CALENDAR_EVENT_SOURCES_LINK : "origina"
    CALENDAR_EVENTS_CACHE ||--o| CALENDAR_AUTOMATION_STATE : "controla"
    STORIES ||--o{ STORY_TRACKS : "compoe"
```

### 3.3 DDL SQLite Unificado (Livre de Conflitos)

```sql
-- ============================================================================
-- KAGE-KOE MASTER SCHEMA (_system/index.sqlite)
-- ============================================================================

-- 1. Controle unificado de migrações por componente (Core + Módulos)
CREATE TABLE IF NOT EXISTS schema_migrations (
    component   TEXT NOT NULL,                       -- 'core_storage' | 'mod_calendar' | 'mod_voice_studio'
    version     INTEGER NOT NULL,
    name        TEXT NOT NULL,
    applied_at  TEXT NOT NULL,                       -- RFC 3339 UTC
    PRIMARY KEY (component, version)
);

-- ============================================================================
-- ANEL INTERNO: CORE STORAGE, STT, DIARIZAÇÃO & MODEL ROUTER
-- ============================================================================

-- 2. Sessões gravadas (espelho indexado de recordings/YYYY/MM/<slug>/metadata.json)
CREATE TABLE IF NOT EXISTS sessions (
    id                  TEXT PRIMARY KEY,            -- UUID v4
    slug                TEXT NOT NULL,
    dir_path            TEXT NOT NULL UNIQUE,        -- Caminho relativo a WorkspacePaths.root_dir
    title               TEXT NOT NULL DEFAULT '',
    started_at          TEXT NOT NULL,               -- RFC 3339 UTC
    ended_at            TEXT,
    duration_ms         INTEGER NOT NULL DEFAULT 0,
    capture_mode        TEXT NOT NULL CHECK (capture_mode IN ('MeetingDualTrack', 'MicOnly')),
    audio_format        TEXT NOT NULL DEFAULT 'flac', -- Nota: migração 0001 v1 publicada com DEFAULT 'opus'; gravadores passam 'flac' explicitamente (v2 alinha default)
    audio_rel_path      TEXT,
    audio_sha256        TEXT,
    is_encrypted        INTEGER NOT NULL DEFAULT 0,  -- 1 quando cifrado via age
    encryption_scheme   TEXT,                        -- NULL | 'age-x25519-v1'
    calendar_event_id   TEXT,                        -- Referência opaca (zero FK para mod-calendar)
    attendees_json      TEXT NOT NULL DEFAULT '[]',
    attendees_text      TEXT NOT NULL DEFAULT '',
    tags_json           TEXT NOT NULL DEFAULT '[]',
    tags_text           TEXT NOT NULL DEFAULT '',
    language_hint       TEXT,
    privacy_profile     TEXT NOT NULL DEFAULT 'HybridWithLocalFallback',
    status              TEXT NOT NULL CHECK (status IN ('recording', 'completed', 'recovered', 'failed')),
    notes_md            TEXT NOT NULL DEFAULT '',
    notes_sha256        TEXT,
    summary_md          TEXT NOT NULL DEFAULT '',
    summary_sha256      TEXT,
    transcript_text     TEXT NOT NULL DEFAULT '',
    metadata_updated_at TEXT NOT NULL,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_started_at ON sessions(started_at DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_status ON sessions(status);
CREATE INDEX IF NOT EXISTS idx_sessions_calendar_event ON sessions(calendar_event_id);

-- 3. Segmentos normalizados da transcrição (espelho de transcript.json)
CREATE TABLE IF NOT EXISTS transcript_segments (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    start_ms        INTEGER NOT NULL,
    end_ms          INTEGER NOT NULL,
    channel         TEXT NOT NULL CHECK (channel IN ('LocalMic', 'SystemAudio', 'Mixed')),
    speaker_id      TEXT,
    speaker_label   TEXT NOT NULL DEFAULT '',
    text            TEXT NOT NULL,
    is_final        INTEGER NOT NULL DEFAULT 1,
    provider        TEXT NOT NULL,
    confidence      REAL,
    UNIQUE(session_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_segments_session_time
    ON transcript_segments(session_id, start_ms);

-- 4. Índice FTS5 por sessão (< 1 ms para busca agregada com BM25)
-- Em FTS5 external-content (https://sqlite.org/fts5.html), cada coluna deve ter o mesmo nome
-- na tabela de conteúdo (`sessions`), logo o id é obtido por JOIN em `sessions.rowid = sessions_fts.rowid`.
CREATE VIRTUAL TABLE IF NOT EXISTS sessions_fts USING fts5(
    title,
    notes_md,
    summary_md,
    transcript_text,
    attendees_text,
    tags_text,
    content='sessions',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_insert AFTER INSERT ON sessions BEGIN
    INSERT INTO sessions_fts(rowid, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES (new.rowid, new.title, new.notes_md, new.summary_md, new.transcript_text, new.attendees_text, new.tags_text);
END;

CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_delete AFTER DELETE ON sessions BEGIN
    INSERT INTO sessions_fts(sessions_fts, rowid, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES ('delete', old.rowid, old.title, old.notes_md, old.summary_md, old.transcript_text, old.attendees_text, old.tags_text);
END;

CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_update
AFTER UPDATE OF title, notes_md, summary_md, transcript_text, attendees_text, tags_text ON sessions BEGIN
    INSERT INTO sessions_fts(sessions_fts, rowid, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES ('delete', old.rowid, old.title, old.notes_md, old.summary_md, old.transcript_text, old.attendees_text, old.tags_text);
    INSERT INTO sessions_fts(rowid, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES (new.rowid, new.title, new.notes_md, new.summary_md, new.transcript_text, new.attendees_text, new.tags_text);
END;

-- 5. Índice FTS5 granular por segmento (jump direto para start_ms)
CREATE VIRTUAL TABLE IF NOT EXISTS transcript_fts USING fts5(
    session_id UNINDEXED,
    start_ms UNINDEXED,
    speaker_label,
    text,
    content='transcript_segments',
    content_rowid='id',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS trg_transcript_fts_insert AFTER INSERT ON transcript_segments BEGIN
    INSERT INTO transcript_fts(rowid, session_id, start_ms, speaker_label, text)
    VALUES (new.id, new.session_id, new.start_ms, new.speaker_label, new.text);
END;

CREATE TRIGGER IF NOT EXISTS trg_transcript_fts_delete AFTER DELETE ON transcript_segments BEGIN
    INSERT INTO transcript_fts(transcript_fts, rowid, session_id, start_ms, speaker_label, text)
    VALUES ('delete', old.id, old.session_id, old.start_ms, old.speaker_label, old.text);
END;

CREATE TRIGGER IF NOT EXISTS trg_transcript_fts_update AFTER UPDATE ON transcript_segments BEGIN
    INSERT INTO transcript_fts(transcript_fts, rowid, session_id, start_ms, speaker_label, text)
    VALUES ('delete', old.id, old.session_id, old.start_ms, old.speaker_label, old.text);
    INSERT INTO transcript_fts(rowid, session_id, start_ms, speaker_label, text)
    VALUES (new.id, new.session_id, new.start_ms, new.speaker_label, new.text);
END;

-- 6. Chunks semânticos e índice vetorial sqlite-vec (extensão vec0)
CREATE TABLE IF NOT EXISTS transcript_chunks (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    chunk_index     INTEGER NOT NULL,
    start_ms        INTEGER NOT NULL,
    end_ms          INTEGER NOT NULL,
    content         TEXT NOT NULL,
    embedding_model TEXT NOT NULL,
    content_sha256  TEXT NOT NULL,
    UNIQUE(session_id, chunk_index)
);

CREATE VIRTUAL TABLE IF NOT EXISTS transcript_vec USING vec0(
    chunk_id INTEGER PRIMARY KEY,
    embedding float[384] distance_metric=cosine
);

-- Evita vetores órfãos em `vec0` quando `sessions` / `transcript_chunks` sofrem CASCADE DELETE.
-- Nota: alterar a dimensão do embedding (ex.: 384 -> 768) exige recriar `transcript_vec` em migração dedicada.
CREATE TRIGGER IF NOT EXISTS trg_transcript_chunks_vec_delete AFTER DELETE ON transcript_chunks BEGIN
    DELETE FROM transcript_vec WHERE chunk_id = old.id;
END;

-- 7. Memória persistente de voiceprints (kage-core-diarization::VoiceprintStore)
CREATE TABLE IF NOT EXISTS voiceprints (
    id              TEXT PRIMARY KEY,                -- UUID v4
    display_name    TEXT NOT NULL,
    email_hint      TEXT,
    embedding_f32   BLOB NOT NULL,                   -- Little-endian f32 L2-normalizado (ex.: 256 * 4 bytes)
    embedding_dim   INTEGER NOT NULL,
    sample_count    INTEGER NOT NULL DEFAULT 1,
    is_locked       INTEGER NOT NULL DEFAULT 0,
    last_seen_at_ms INTEGER,
    created_at_ms   INTEGER NOT NULL,
    updated_at_ms   INTEGER NOT NULL
);

-- 8. Glossário persistente para hotwords (kage-core-stt / diarization)
CREATE TABLE IF NOT EXISTS glossary_terms (
    term            TEXT PRIMARY KEY,
    canonical_form  TEXT NOT NULL,
    boost_weight    REAL NOT NULL DEFAULT 1.5,
    language_hint   TEXT,
    created_at_ms   INTEGER NOT NULL
);

-- 9. Fila durável do Model Router (kage-core-router::DurableJobQueue)
CREATE TABLE IF NOT EXISTS router_jobs (
    id                  TEXT PRIMARY KEY,            -- UUID v4
    domain              TEXT NOT NULL CHECK (domain IN ('stt', 'llm', 'tts')),
    session_id          TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    idempotency_key     TEXT NOT NULL UNIQUE,
    privacy_profile     TEXT NOT NULL CHECK (privacy_profile IN ('air_gapped_local_only', 'hybrid_with_local_fallback')),
    payload_ref_json    TEXT NOT NULL,               -- Ponteiro leve p/ arquivo em disco + offsets (zero BLOB PCM)
    status              TEXT NOT NULL CHECK (status IN ('pending', 'in_progress', 'retry_scheduled', 'completed', 'dead_letter')),
    attempts            INTEGER NOT NULL DEFAULT 0,
    max_attempts        INTEGER NOT NULL DEFAULT 12,
    next_attempt_at_ms  INTEGER NOT NULL,
    lease_until_ms      INTEGER,
    last_error_kind     TEXT,
    last_error_msg      TEXT,
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_router_jobs_due
    ON router_jobs(domain, status, next_attempt_at_ms)
    WHERE status IN ('pending', 'retry_scheduled');

CREATE INDEX IF NOT EXISTS idx_router_jobs_lease
    ON router_jobs(status, lease_until_ms)
    WHERE status = 'in_progress';

-- 10. Fila outbox de pós-processamento (reconciliada da RFC 04 durable_jobs)
CREATE TABLE IF NOT EXISTS pipeline_jobs (
    id                  TEXT PRIMARY KEY,            -- UUID v4
    job_kind            TEXT NOT NULL CHECK (job_kind IN ('stt_reprocess', 'diarize_session', 'embed_session', 'summarize_session', 'convert_artifact')),
    session_id          TEXT REFERENCES sessions(id) ON DELETE CASCADE,
    dedupe_key          TEXT UNIQUE,
    payload_json        TEXT NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('pending', 'running', 'succeeded', 'failed_retryable', 'dead_letter')),
    priority            INTEGER NOT NULL DEFAULT 100,
    attempts            INTEGER NOT NULL DEFAULT 0,
    max_attempts        INTEGER NOT NULL DEFAULT 5,
    next_attempt_at_ms  INTEGER NOT NULL,
    locked_by           TEXT,
    locked_until_ms     INTEGER,
    last_error          TEXT,
    created_at_ms       INTEGER NOT NULL,
    updated_at_ms       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_pipeline_jobs_poll
    ON pipeline_jobs(status, next_attempt_at_ms, priority);

-- ============================================================================
-- ANEL EXTERNO: SUMMARIZER, SCHEDULER, CALENDÁRIOS & VOICE STUDIO
-- ============================================================================

-- 11. Histórico de resumos (kage-mod-summarizer)
CREATE TABLE IF NOT EXISTS summaries (
    id              TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    template_id     TEXT NOT NULL,
    output_language TEXT NOT NULL,
    provider_used   TEXT NOT NULL,
    privacy_profile TEXT NOT NULL,
    source_hash     TEXT NOT NULL,
    file_rel_path   TEXT NOT NULL,
    is_active       INTEGER NOT NULL DEFAULT 1,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_summaries_session ON summaries(session_id, created_at DESC);

-- 12. Agendador de exportações (kage-mod-scheduler)
CREATE TABLE IF NOT EXISTS export_jobs (
    id                      TEXT PRIMARY KEY,
    name                    TEXT NOT NULL UNIQUE,
    enabled                 INTEGER NOT NULL DEFAULT 1,
    cron_expr               TEXT NOT NULL,
    timezone                TEXT NOT NULL DEFAULT 'Local',
    trigger_mode            TEXT NOT NULL DEFAULT 'cron' CHECK (trigger_mode IN ('cron', 'after_session', 'both')),
    post_session_delay_secs INTEGER NOT NULL DEFAULT 300,
    artifacts_json          TEXT NOT NULL,
    destination_kind        TEXT NOT NULL CHECK (destination_kind IN ('LocalFolder', 'S3Compatible', 'Sftp', 'WebDav', 'Webhook')),
    destination_config_json TEXT NOT NULL,           -- Sem segredos; credenciais apontam para SecretVault
    destination_fingerprint TEXT NOT NULL,
    naming_pattern          TEXT NOT NULL DEFAULT '{YYYY}-{MM}-{DD}_{slug}_{tipo}.{ext}',
    calendar_filter         TEXT,
    tag_filter              TEXT,
    catch_up_on_wake        INTEGER NOT NULL DEFAULT 1,
    last_run_at             TEXT,
    next_run_at             TEXT NOT NULL,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_export_jobs_due ON export_jobs(enabled, next_run_at);

CREATE TABLE IF NOT EXISTS export_runs (
    id              TEXT PRIMARY KEY,
    job_id          TEXT NOT NULL REFERENCES export_jobs(id) ON DELETE CASCADE,
    trigger_kind    TEXT NOT NULL CHECK (trigger_kind IN ('scheduled', 'catch_up', 'manual', 'post_session')),
    status          TEXT NOT NULL CHECK (status IN ('running', 'succeeded', 'partial_failure', 'failed', 'skipped_missed_window')),
    started_at      TEXT NOT NULL,
    finished_at     TEXT,
    exported_count  INTEGER NOT NULL DEFAULT 0,
    skipped_count   INTEGER NOT NULL DEFAULT 0,
    failed_count    INTEGER NOT NULL DEFAULT 0,
    error_summary   TEXT
);

CREATE INDEX IF NOT EXISTS idx_export_runs_job_time ON export_runs(job_id, started_at DESC);

CREATE TABLE IF NOT EXISTS export_artifact_hashes (
    job_id                  TEXT NOT NULL REFERENCES export_jobs(id) ON DELETE CASCADE,
    session_id              TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    artifact_kind           TEXT NOT NULL,
    destination_fingerprint TEXT NOT NULL,
    content_sha256          TEXT NOT NULL,
    remote_location         TEXT NOT NULL,
    bytes_written           INTEGER NOT NULL,
    exported_at             TEXT NOT NULL,
    PRIMARY KEY (job_id, session_id, artifact_kind, destination_fingerprint)
);

-- 13. Cache de calendários e automação (kage-mod-calendar)
CREATE TABLE IF NOT EXISTS calendar_sources (
    source_id           TEXT PRIMARY KEY,
    kind                TEXT NOT NULL CHECK (kind IN ('MacOsEventKit', 'GoogleOAuth', 'OutlookGraph', 'ICloudCalDav', 'ICalFeed')),
    display_name        TEXT NOT NULL,
    account_hint        TEXT,
    config_json         TEXT NOT NULL,               -- Zero segredos
    auth_state          TEXT NOT NULL CHECK (auth_state IN ('Ready', 'NeedsAuth', 'ReauthRequired', 'TenantBlocked', 'PermissionDenied')),
    poll_interval_secs  INTEGER NOT NULL DEFAULT 300,
    enabled             INTEGER NOT NULL DEFAULT 1,
    last_synced_at      TEXT,
    last_error          TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS calendar_collections (
    id                      INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id               TEXT NOT NULL REFERENCES calendar_sources(source_id) ON DELETE CASCADE,
    external_calendar_id    TEXT NOT NULL,
    display_name            TEXT NOT NULL,
    color_hex               TEXT,
    language_hint           TEXT,                    -- Override manual por calendário (ADR-0008); NULL usa fallback global
    is_primary              INTEGER NOT NULL DEFAULT 0,
    is_selected             INTEGER NOT NULL DEFAULT 1,
    automation_enabled      INTEGER NOT NULL DEFAULT 1,
    sync_cursor             TEXT,
    ctag                    TEXT,
    etag                    TEXT,
    content_sha256          TEXT,
    delta_window_start      TEXT,
    delta_window_end        TEXT,
    last_full_sync_at       TEXT,
    UNIQUE(source_id, external_calendar_id)
);

CREATE TABLE IF NOT EXISTS calendar_events_cache (
    id                      INTEGER PRIMARY KEY AUTOINCREMENT,
    canonical_id            TEXT NOT NULL UNIQUE,
    -- RESTRICT impede que remover uma fonte (ex.: Google) apague eventos ainda presentes em outra (ex.: EventKit).
    -- O código de desconexão re-elege um vínculo sobrevivente em `calendar_event_sources_link` antes de podar órfãos.
    primary_source_id       TEXT NOT NULL REFERENCES calendar_sources(source_id) ON DELETE RESTRICT,
    collection_id           INTEGER NOT NULL REFERENCES calendar_collections(id) ON DELETE RESTRICT,
    external_id             TEXT NOT NULL,
    ical_uid                TEXT,
    master_event_id         TEXT,
    recurrence_id_ms        INTEGER,
    dedup_fingerprint       TEXT NOT NULL,
    title                   TEXT NOT NULL,
    starts_at_ms            INTEGER NOT NULL,
    ends_at_ms              INTEGER NOT NULL,
    original_timezone       TEXT,
    is_all_day              INTEGER NOT NULL DEFAULT 0,
    status                  TEXT NOT NULL CHECK (status IN ('Confirmed', 'Tentative', 'Cancelled')),
    my_response_status      TEXT NOT NULL CHECK (my_response_status IN ('Accepted', 'Tentative', 'Declined', 'NeedsAction', 'Unknown')),
    organizer_name          TEXT,
    organizer_email         TEXT,
    meeting_url             TEXT,
    meeting_platform        TEXT,
    extracted_links_json    TEXT NOT NULL DEFAULT '[]',
    location                TEXT,
    notes_sanitized         TEXT,
    etag                    TEXT,
    raw_rrule               TEXT,
    updated_at_ms           INTEGER,
    is_deleted              INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_cal_events_window ON calendar_events_cache(starts_at_ms, ends_at_ms) WHERE is_deleted = 0;
CREATE INDEX IF NOT EXISTS idx_cal_events_dedup ON calendar_events_cache(dedup_fingerprint) WHERE is_deleted = 0;
CREATE INDEX IF NOT EXISTS idx_cal_events_uid ON calendar_events_cache(ical_uid) WHERE ical_uid IS NOT NULL;

CREATE TABLE IF NOT EXISTS calendar_event_attendees (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    event_row_id    INTEGER NOT NULL REFERENCES calendar_events_cache(id) ON DELETE CASCADE,
    name            TEXT,
    email           TEXT,
    role            TEXT NOT NULL CHECK (role IN ('Organizer', 'Required', 'Optional', 'Resource', 'Unknown')),
    response_status TEXT NOT NULL CHECK (response_status IN ('Accepted', 'Tentative', 'Declined', 'NeedsAction', 'Unknown')),
    is_self         INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_cal_attendees_event ON calendar_event_attendees(event_row_id);

CREATE TABLE IF NOT EXISTS calendar_event_sources_link (
    event_row_id        INTEGER NOT NULL REFERENCES calendar_events_cache(id) ON DELETE CASCADE,
    source_id           TEXT NOT NULL REFERENCES calendar_sources(source_id) ON DELETE CASCADE,
    collection_id       INTEGER NOT NULL REFERENCES calendar_collections(id) ON DELETE CASCADE,
    external_id         TEXT NOT NULL,
    etag                TEXT,
    last_seen_at_ms     INTEGER NOT NULL,
    PRIMARY KEY (source_id, collection_id, external_id)
);

CREATE TABLE IF NOT EXISTS calendar_automation_state (
    dedup_fingerprint   TEXT PRIMARY KEY,
    ical_uid            TEXT,                        -- Âncora secundária para preservar estado quando a chave de fallback 2/3 evolui
    occurrence_key      TEXT NOT NULL,
    state               TEXT NOT NULL,
    linked_session_id   TEXT,                        -- Referência opaca p/ evitar cascade em limpeza de cache
    dismissed_until_ms  INTEGER,
    updated_at_ms       INTEGER NOT NULL
);

-- 14. Índice do Voice Studio e Timeline (kage-mod-voice-studio)
CREATE TABLE IF NOT EXISTS voice_profiles (
    id                      TEXT PRIMARY KEY,        -- UUID v4
    name                    TEXT NOT NULL,
    engine_tier             TEXT NOT NULL CHECK (engine_tier IN ('EmbeddedOnnx', 'LocalVoiceboxSidecar', 'RemoteOrCloudApi')),
    engine_id               TEXT,
    language                TEXT,
    reference_audio_rel     TEXT,                    -- Relativo a _system/voiceprints/profiles/<id>/
    reference_transcript    TEXT,
    voice_design_prompt     TEXT,
    consent_confirmed       INTEGER NOT NULL DEFAULT 0,
    linked_voiceprint_id    TEXT REFERENCES voiceprints(id) ON DELETE SET NULL,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS stories (
    id                      TEXT PRIMARY KEY,        -- UUID v4
    slug                    TEXT NOT NULL UNIQUE,
    dir_path                TEXT NOT NULL UNIQUE,    -- Relativo a WorkspacePaths.root_dir (stories/<slug>/)
    title                   TEXT NOT NULL,
    author                  TEXT,
    source_sessions_json    TEXT NOT NULL DEFAULT '[]',
    target_sample_rate_hz   INTEGER NOT NULL DEFAULT 44100,
    target_lufs             REAL NOT NULL DEFAULT -16.0,
    status                  TEXT NOT NULL CHECK (status IN ('draft', 'rendering', 'ready', 'failed')),
    output_rel_path         TEXT,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS story_tracks (
    id          TEXT PRIMARY KEY,
    story_id    TEXT NOT NULL REFERENCES stories(id) ON DELETE CASCADE,
    track_index INTEGER NOT NULL,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('Dialogue', 'Narration', 'MusicBed', 'Sfx')),
    gain_db     REAL NOT NULL DEFAULT 0.0,
    muted       INTEGER NOT NULL DEFAULT 0,
    solo        INTEGER NOT NULL DEFAULT 0,
    UNIQUE(story_id, track_index)
);
```

### 3.4 Matriz de Propriedade (Leitura / Escrita por Tabela)

| Tabela SQLite | Crate Escritora Primária (via Writer Actor `kage-core-storage`) | Crates Leitoras |
| :--- | :--- | :--- |
| `schema_migrations` | `kage-core-storage` (registry central) | `kage-core-storage`, `kage-core-cli`, `apps/cli` |
| `sessions` | `kage-core-storage` (`SessionStore`), `kage-mod-summarizer` (via `SessionStore::update_summary`) | `kage-core-storage`, `kage-core-cli`, `kage-mod-scheduler`, `kage-mod-mcp`, `apps/desktop` |
| `transcript_segments` | `kage-core-storage` (`SessionStore`), `kage-core-diarization` (atualização speaker label via `SessionStore`) | `kage-core-storage`, `kage-mod-converter`, `kage-mod-mcp`, `apps/desktop` |
| `sessions_fts` / `transcript_fts` | Triggers SQLite automáticos sobre `sessions` / `transcript_segments` | `kage-core-storage`, `kage-core-cli`, `kage-mod-mcp`, `apps/desktop` |
| `transcript_chunks` / `transcript_vec` | `kage-core-storage` (worker de embeddings) | `kage-core-storage`, `kage-mod-mcp`, `apps/desktop` |
| `voiceprints` | `kage-core-storage` (`SqliteVoiceprintStore` implementando `kage-core-diarization::VoiceprintStore`) | `kage-core-diarization`, `apps/desktop` |
| `glossary_terms` | `kage-core-storage` (API de glossário) | `kage-core-stt`, `kage-core-diarization`, `kage-mod-dictation`, `apps/desktop` |
| `router_jobs` | `kage-core-storage` (`SqliteRouterJobQueue` implementando `kage-core-router::DurableJobQueue`) | `kage-core-router` (`kage-core-stt`, `kage-mod-summarizer`, `kage-mod-voice-studio`), `kage-core-cli` |
| `pipeline_jobs` | `kage-core-storage` (`PipelineJobQueue`) | `apps/desktop`, `apps/cli`, `kage-mod-summarizer`, `kage-mod-converter` |
| `summaries` | `kage-mod-summarizer` (via `kage-core-storage`) | `kage-mod-summarizer`, `kage-mod-scheduler`, `apps/desktop` |
| `export_jobs`, `export_runs`, `export_artifact_hashes` | `kage-mod-scheduler` (via handle DB de `kage-core-storage`) | `kage-mod-scheduler`, `apps/cli`, `apps/desktop` |
| `calendar_*` (6 tabelas) | `kage-mod-calendar` (via handle DB de `kage-core-storage`) | `kage-mod-calendar`, `apps/desktop`, `apps/cli` |
| `voice_profiles`, `stories`, `story_tracks` | `kage-mod-voice-studio` (via handle DB de `kage-core-storage`) | `kage-mod-voice-studio`, `kage-mod-mcp`, `apps/desktop`, `apps/cli` |

### 3.5 Contrato Canônico em Disco (`WorkspacePaths` + `AppRuntimeDirs`)

```text
<WorkspaceRoot>/                                      # Instalado: ~/Meetings/ | Portátil: <KAGE_KOE_DATA_DIR> ou ./data/
├── _system/
│   ├── index.sqlite                                  # Banco SQLite único (WAL + FTS5 + sqlite-vec + SQLCipher opt-in)
│   ├── models/                                       # Pesos verificados por SHA-256 (silero-vad, whisper, parakeet, pyannote, wespeaker, kokoro, qwen3)
│   ├── templates/
│   │   ├── summaries/*.md                            # MiniJinja + YAML frontmatter
│   │   └── pdf/*.typ                                 # Temas Typst offline
│   └── voiceprints/profiles/<uuid>/reference.wav     # Amostras de referência de clonagem zero-shot
├── recordings/YYYY/MM/YYYY-MM-DD_HH-MM_<slug>/
│   ├── metadata.json                                 # Contrato canônico (schema_version = 1)
│   ├── audio.flac[.age]                              # Padrão lossless (§6.1.2); captura RT em audio.wav.part (ou .wav/.opus opcional)
│   ├── transcript.txt[.age]                          # Legível por humanos/Obsidian ([HH:MM:SS] Speaker: texto)
│   ├── transcript.json[.age]                         # Segmentos + word timestamps + channel + speaker_id + provider + confidence
│   ├── notes.md[.age]                                # Anotações manuais (nunca sobrescritas sem ação explícita)
│   ├── summary.md[.age]                              # Resumo gerado (com frontmatter YAML de proveniência)
│   └── exports/                                      # Derivados PDF, DOCX, HTML, SRT, VTT, ZIP
└── stories/YYYY-MM-DD_<slug>/
    ├── project.json                                  # Fonte declarativa da Timeline Multi-Track (schema_version = 1)
    ├── script.md / cover.png
    ├── clips/seg_*.wav + *.peaks.bin                 # Cache BLAKE3 + envelope RMS
    ├── assets/                                       # Trilhas BGM / SFX
    └── exports/output.{m4b,mp3}                      # Export final com capítulos (chpl/tx3g ou CHAP/CTOC)

<AppRuntimeDirs>                                      # Instalado: OS AppSupport/LocalAppData/XDG | Portátil: <WorkspaceRoot>/_system/
├── config/config.toml                                # Configuração única unificada (sem API keys literais!)
├── logs/                                             # Logs rotativos com redação de tokens/senhas
├── runtimes/voice-studio/                            # Binário uv + CPython + .venv (MLX/CUDA/CPU) + runtime.json
├── locks/scheduler.lock                              # Lock advisory fs2 (GUI vs kage CLI)
├── cache/                                            # Cache efêmero Typst / HTTP
└── secrets.vault.age                                 # Cofre portátil cifrado (usado apenas no modo portátil ou Linux sem Secret Service)
```

**Regras de Extensão Cifrada (`.age`):**
- Quando `security.encryption.mode = "always"` ou sessão marcada com tag confidencial (`#confidencial`, `#rh`, `#juridico`, `1:1`, modo padrão `confidential_only`), o áudio flui em streaming diretamente para `audio.wav.age.part` (ou `audio.opus.age.part` se `audio_format = "opus"`, blocos ChaCha20-Poly1305 de 64 KiB conforme [c2sp.org/age](https://c2sp.org/age) via chave pública `age1...`). No `SessionCompleted`, sessões em `audio_format = "flac"` transcodificam o stream em memória para `audio.flac.age`, verificam a contagem de frames e removem `audio.wav.age.part` de forma segura (zero plaintext em SSD).
- Os artefatos textuais gerados em sessões cifradas recebem sufixo `.age` (`transcript.txt.age`, `transcript.json.age`, `notes.md.age`, `summary.md.age`), mantendo `metadata.json` em claro com `"encryption": { "enabled": true, "scheme": "age-x25519-v1" }` para recuperação e listagem determinística (sem expor notas nem transcrição na pasta).

### 3.6 Registro Mestre de Eventos de Domínio

| Evento | Camada / Canal | Produtor | Consumidores Principais | Efeito & Garantia de Entrega |
| :--- | :--- | :--- | :--- | :--- |
| `CoreEvent::SessionStarted` | `kage-core-bus` (`broadcast`) | `kage-core-audio` / Orquestrador | `kage-core-storage`, `kage-mod-calendar`, `apps/desktop` | Cria pasta e linha `sessions(status='recording')`; `mod-calendar` dispara `EnrichActiveSession` se houver reunião casada. |
| `CoreEvent::AudioSilenceWarning` | `kage-core-bus` (`broadcast`) | `TccSilenceWatchdog` (`kage-core-audio`) | `apps/desktop`, `kage-core-cli` | Alerta não-fatal quando `is_absolute_silence` persiste `>= 2000 ms` desde o início (diagnóstico de TCC negado) ou, desde a T42, por 10 s depois de já ter havido som (texto neutro, um aviso por sequência). |
| `CoreEvent::AudioDeviceSwitched` | `kage-core-bus` (`broadcast`) | `kage-core-audio` | `apps/desktop`, logger | Informa troca de output/mic (ex.: Speakers -> AirPods) e nova taxa de amostragem após rebuild do Aggregate Device. |
| `CoreEvent::AudioActivityHeartbeat` | `kage-core-bus` (`broadcast`) | `kage-core-audio` + `kage-core-vad` (1 Hz) | `kage-mod-calendar`, `apps/desktop` | Alimenta contador de silêncio sustentado para Auto-Stop e medidor RMS da UI sem trafegar PCM bruto no bus. |
| `CoreEvent::TranscriptSegmentReady` | `kage-core-bus` (`broadcast`) | `kage-core-stt` + `kage-core-diarization` | `kage-core-storage`, `apps/desktop`, `kage-mod-dictation` | Atualiza legenda em tempo real (`is_final=false/true`); finais persistem em `transcript_segments` + `transcript_fts`. |
| `CoreEvent::BookmarkAdded` | `kage-core-bus` (`broadcast`) | Orquestrador Core | `kage-core-storage`, `apps/desktop` | Marca timestamp exato na sessão (`Cmd+Shift+M`). |
| `CoreEvent::ProviderFailover` | `kage-core-bus` (`broadcast`) | `kage-core-router` (`RouterEventSink`) | `apps/desktop`, telemetria | Informa mudança na cadeia STT/LLM/TTS e abertura de `CircuitBreaker`. |
| `CoreEvent::SessionCompleted` | `kage-core-bus` + **`pipeline_jobs`** | `kage-core-storage` (Outbox) | `kage-mod-summarizer`, `kage-mod-converter`, `kage-mod-scheduler`, `kage-mod-voice-studio`, `apps/desktop` | Garantido contra `Lagged`/app fechado pela inserção atômica na tabela `pipeline_jobs` antes do `publish()`. |
| `CoreEvent::NotesUpdated` | `kage-core-bus` (`broadcast`) | `kage-core-storage` | `kage-mod-summarizer`, `apps/desktop` | Sinaliza atualização atômica de `notes.md` e índice FTS5. |
| `CoreEvent::StorageIndexed` | `kage-core-bus` (`broadcast`) | `kage-core-storage` | `apps/desktop`, `kage-mod-mcp` | Confirma commit de sessão recuperada/re-indexada no `index.sqlite`. |
| `CoreEvent::ModuleArtifactReady` | `kage-core-bus` (`broadcast`) | `kage-mod-summarizer`, `kage-mod-converter` | `kage-mod-converter`, `kage-mod-scheduler`, `kage-mod-voice-studio`, `apps/desktop` | Encadeia `summary.md` -> PDF/DOCX -> pós-exportação / podcast sem acoplar Core a módulos. |
| `CoreEvent::ModelAssetUpdated` | `kage-core-bus` (`broadcast`) | `kage-core-stt` (`ModelManager`) | Background drainer (`router_jobs`), `apps/desktop` | Desperta fila durável offline assim que um modelo local é baixado e verificado por SHA-256. |
| `CalendarChangeSignal` | Canal interno `kage-mod-calendar` | `EventKit` / Poll Sync | `kage-mod-calendar` (`MeetingAutomationEngine`) | Dispara reavaliação da janela de reuniões sem trafegar tipos de calendário no Core. |

---

## 4. Matriz de Riscos Técnicos & Mitigações (Top 10)

| # | Risco Técnico | Severidade | Probabilidade | Mitigação Verificável | Sinal / Teste de Detecção |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **1** | **Bloqueio silencioso TCC no Core Audio Process Tap (`AudioHardwareCreateProcessTap` retorna `noErr` com zeros `0.0`)** | Crítica | Alta (se assinatura ou TCC falhar) | Watchdog `TccSilenceWatchdog` (`is_absolute_silence` por `2_000 ms` desde o início sem nenhuma amostra `!= 0.0`) emite `CoreEvent::AudioSilenceWarning` sem abortar disco; assinatura persistente `KageKoe Local Dev` (`ADR-0003`) mantém `csreq` idêntico entre builds. | Teste unitário com `MockAudioBackend` injetando `2_000 ms` de `0.0f32`; no macOS, teste pós-rebuild + `codesign -d -r-` e `log show --predicate 'subsystem == "com.apple.TCC"'`. |
| **2** | **Vazamento visual via `ScreenCaptureKit` no macOS 15+/26 (`sharingType = .none` ignorado em captura de tela inteira)** | Crítica (Stealth) | Alta (quando janela aberta) | Operação **100% headless** por padrão (`start_headless = true`), `LSUIElement = true` + `ActivationPolicy::Accessory`, `NSPanel` não-ativável, **Panic Hide** global (`Cmd+Shift+H` < 16 ms), `ScreenShareWatcher` (`auto_hide_on_screen_share`) e ícone camaleão na Menu Bar. | Teste manual/E2E compartilhando tela inteira no Meet/Zoom/OBS no macOS 15+/26; cronômetro de resposta do `Cmd+Shift+H` (`< 16 ms`) sem perda de frames no SPSC/disco. |
| **3** | **Contenção / Vazamento de RAM & VRAM entre `kage-worker-stt` (Whisper/Parakeet), Diarização ONNX (`pyannote`/`WeSpeaker`) e Sidecar `uv` (Qwen3-TTS/Chatterbox)** | Alta | Alta (Macs 8–16 GB) | Todos os modelos locais pesados rodam em subprocessos encerráveis (`kage-worker-stt` — estendido ou espelhado para `pyannote`/`WeSpeaker` no Marco 3 — e `LocalVoiceboxSidecar`); LRU máximo de 1 modelo no sidecar; `idle_shutdown` automático (90s STT/ML / 15m Voice) com `SIGTERM` -> `SIGKILL` devolvendo 100% da RAM/VRAM; serialização explícita de unload STT antes de LLM/TTS local pesado. | Teste de ciclo de vida spawn -> inferência -> `idle_timeout` verificando `kill(pid, 0) == ESRCH` e queda de footprint RSS/VRAM medida via `ps`/`vmmap` + watchdog `max_rss_mb`. |
| **4** | **Falhas de OAuth, Admin Consent M365 (`AADSTS90094`), CalDAV `401` e corrida de `refresh_token` rotacionado** | Alta | Alta | Mutex `Single-Flight` por `source_id` com *double-checked locking* antes de `/token`; parada imediata de polling CalDAV no primeiro HTTP `401`; detecção explícita `TenantConsentRequired` oferecendo fallback via **EventKit** (macOS) ou feed **`.ics`**. | Suite `wiremock` disparando 10 refreshes simultâneos (valida exatamente 1 POST `/token`), simulação `AADSTS90094`, `410 Gone` (Google/Graph) e `401` CalDAV. |
| **5** | **Corrupção em Crash/Sleep, `SQLITE_BUSY` entre GUI/`kage` CLI ou modo portátil em `exFAT`** | Alta | Média | Gravação incremental em `audio.wav.part` (ou `.opus.part`) com `flush 1s` + `fsync 5s` + `recover_on_startup()` (ignorando `.part` ativo `< 30s`); escritor SQLite único em `WAL` (`busy_timeout=5000`); lock exclusivo `fs2` (`scheduler.lock`); `NSSupportsSuddenTermination = false`; checagem `statfs` bloqueando/alertando WAL em `exFAT`. | Chaos test com `SIGKILL` aos 10s de gravação validando recuperação `>= 9s`; teste de contenção paralela GUI + `kage run-scheduled-exports`; teste unitário de detecção de filesystem. |
| **6** | **Segurança FFI Swift ↔ Rust e Library Validation (`ort` + callbacks RT sem ARC)** | Alta | Média | Callbacks RT Core Audio em Swift `@convention(c)` sem alocação, locks ou retain/release; buffers Swift↔Rust encapsulados em `KageFfiBuffer` com `Drop` RAII (`kage_ffi_free_buffer`); `libonnxruntime.dylib` assinado dentro de `Contents/Frameworks/` (Hardened Runtime sem `disable-library-validation`); `KageMacAudio`/`KageMacSpeech` sem `AppKit`/`EventKit`. | `cargo test -p 'kage-core-*'`, `otool -L` verificando ausência de `AppKit`/`EventKit` em `kage-core`, `codesign --verify --deep --strict` e stress test de device hot-plug sem leaks ASan/TSan. |
| **7** | **Injeção de diretivas Typst, fontes ausentes ou quebra de layout no `kage-mod-converter`** | Média | Média | `KageTypstWorld` em memória com rede desativada e sandbox estrito de diretório; escape obrigatório em `escape_typst_text()` / `escape_typst_string()` para todos os nós e atributos AST do `comrak`; fontes `Inter` e `JetBrains Mono` embarcadas via `include_bytes!`. | Teste de segurança injetando `#read("/etc/passwd")` e `<script>` em Markdown verificando escape integral; golden tests PDF (`%PDF-1.7`) e DOCX em `< 100 ms`. |
| **8** | **Criptografia `age`/SQLCipher vs busca FTS5, compatibilidade Obsidian e perda de chave privada** | Alta | Baixa | Modo padrão compatível com Obsidian/FileVault (`confidential_only`); quando cifrado em `age`, grava em streaming direto para `audio.wav.age.part` -> `audio.flac.age` (zero plaintext em SSD), prevê recuperação parcial de `.age.part` truncado até o último chunk STREAM de 64 KiB completo, e indexa metadados/tokens apenas no SQLite protegido por SQLCipher (`SecretVault`); geração obrigatória de `recovery-key.txt` no setup do cofre. | Teste de round-trip streaming `age` `> 50 MiB` com pico de RAM `< 10 MiB`; simulação de crash em `.age.part`; verificação de zero-cleartext em disco para sessão confidencial; teste de migração atômica SQLCipher. |
| **9** | **Dessincronização WASAPI Loopback em silêncio no Windows e ausência de exclusão de janela no Linux X11/Wayland** | Média | Média | Timer/relógio monotônico QPC no worker WASAPI injeta frames `0.0f32` alinhados quando `GetNextPacketSize() == 0` por `> 20 ms`; no Linux, PipeWire `PW_KEY_STREAM_CAPTURE_SINK` + fallback PulseAudio `.monitor` e operação headless padrão (+ docs Hyprland `noscreenshare`). | Teste de gravação de 5 min no Windows com áudio intermitente validando drift `LocalMic` vs `SystemAudio` `< 20 ms`; teste Linux com e sem socket PipeWire. |
| **10** | **Quebra silenciosa de assinatura `KageKoe Local Dev` (OpenSSL 3.x `-legacy`, duplicatas CN ou CLIs sem `__info_plist`)** | Alta | Média | `setup-macos-codesign.sh` usa `-legacy` no PKCS#12, detecta duplicatas antes de importar e aplica `set-key-partition-list`; `kage-core` e `kage` embutem `__TEXT,__info_plist` no link Mach-O e recebem assinatura inside-out (sem `--deep` final). | Execução idempotente dupla de `setup-macos-codesign.sh`; `codesign --verify --deep --strict`; teste de captura via symlink `/usr/local/bin/kage-core` sem `SIGABRT` TCC. |

---

## 5. Roadmap de Implementação Incremental (Marcos 0 a 4)

Cada marco abaixo entrega valor funcional testável de ponta a ponta preservando `just test-core` e `just verify-boundaries` verdes em cada etapa.

### Marco 0 — Core Headless Testável (Fundação Hexagonal & Captura/Transcrição em CLI)

**Objetivo:** Colocar todo o pipeline `Captura Dual-Track -> Disco Anti-Crash -> Silero VAD -> STT -> SQLite FTS5 -> kage-core CLI` operando de forma 100% headless no macOS sem nenhuma UI Tauri nem módulo externo.

- **Fatias Ordenadas:**
  1. **Contratos do Bus & Armazenamento Base (`kage-core-bus`, `kage-core-storage`) ✅:** implementar `CoreCommand`, `CommandBus` (`CommandBusClosed`), `CoreEvent` consolidados, `SecretVault` trait, `WorkspacePaths` (com `./data` + `APPIMAGE`), `AppRuntimeDirs`, `atomic_write_bytes`, ator escritor SQLite + `schema_migrations` + tabelas `sessions`, `transcript_segments`, `sessions_fts` (sem `session_id`), `transcript_fts` e `recover_on_startup()`.
  2. **Particionamento SwiftPM (`KageMacFFI` C + `KageMacAudio`) ✅:** cindir `native/macos-bridge/Package.swift`, implementar `AudioHardwareCreateProcessTap` (`CATapDescription`, Private Aggregate Device ancorado em alto-falantes embutidos com fallback para `DefaultOutputDevice`, listener de troca de device, IOProc HAL direto para mic com `MicDeviceSelection`) e `kage_mac_audio.h`.
  3. **Pipeline Lock-Free, FLAC & VAD (`kage-core-audio`, `kage-core-vad`) ✅:** `rtrb` SPSC (`PcmPacket` em banda), `AudioIngestWorker`, `TccSilenceWatchdog`, gravador anti-crash `audio.wav.part` (`CrashRecovery`) + conversão pós-sessão para `audio.flac` (`flacenc` + `claxon` em `kage-core-storage`), `RubatoResampler` para 16 kHz mono e `SileroOnnxVad` v5 + `SpeechSegmenter` (`ort`, validados em hardware).
  4. **STT Base & CLI do Core (`kage-core-stt`, `kage-core-cli`) 🟡:** `KageMacSpeech` (`SFSpeechRecognizer` + `SequentialRecognizer` "ao vivo quando livre" em `571f040`), `kage-core record`/`status`/`doctor`/`sessions`/`search`, `__TEXT,__info_plist` + *disclaim* e teste de crash DoD (`SIGKILL` + `doctor` ~100% FLAC + frases) validados em hardware; pendentes apenas `transcribe`/`models` na CLI e `SpeechAnalyzer` (Marco 1). Adaptador Cloud BYOK básico opcional entra no Marco 2.
- **Definition of Done (DoD):**
  - `kage-core record` grava microfone + áudio de uma chamada/player no macOS em dual-track (`audio.flac` — ou `audio.wav` no modo lossless bruto — + `transcript.txt` + `transcript.json` + `metadata.json`) sem pílula de *Screen Recording*.
  - `SIGKILL` no meio da gravação seguido de `kage-core doctor` / novo comando recupera `audio.wav.part` preservando `>= 90%` do áudio até o último flush e conclui a conversão para `audio.flac`.
  - `kage-core search "<termo>"` retorna hits em `< 1 ms` com normalização de acentos PT-BR.
- **Comandos de Verificação:**
  ```bash
  just test-core
  just verify-boundaries
  otool -L target/debug/kage-core | grep -E "AppKit|EventKit" && exit 1 || true
  cargo run -p kage-core-cli --bin kage-core -- --help
  ```

---

### Marco 1 — Stealth App macOS + Apple Speech Completo + Whisper Worker & Assinatura TCC

**Objetivo:** Entregar o aplicativo desktop stealth `KageKoe.app` no macOS com assinatura local persistente (zero perda TCC entre builds), Apple Speech completo e `kage-worker-stt` isolado para Whisper local com devolução total de RAM/VRAM.

- **Fatias Ordenadas:**
  1. **Assinatura & Instalação macOS (`scripts/setup-macos-codesign.sh`, `scripts/install-macos.sh`, `justfile`):** endurecer OpenSSL `-legacy`, `set-key-partition-list`, detecção de duplicatas, assinatura inside-out, `just build-macos` e `just package-macos-portable`.
  2. **Stealth Shell (`apps/desktop/src-tauri`, `KageMacStealth`):** implementar `LSUIElement = true`, `ActivationPolicy::Accessory`, `NSPanel` não-ativável para `hud`, `sharingType = .none`, hotkeys globais (`Cmd+Shift+R`, `Cmd+Shift+H`, `Cmd+Shift+M`), `ScreenShareWatcher` (`auto_hide_on_screen_share`), ícone camaleão na Menu Bar e manifestos endurecidos (`tauri.conf.json`, `Info.plist`, `capabilities/default.json`).
  3. **Apple Speech & Worker Whisper (`KageMacSpeech`, `kage-core-stt`, `kage-worker-stt`):** completar `SpeechAnalyzer`/`SpeechTranscriber` (macOS 26+) + *Sliding Re-sessioning* 46s/1.5s overlap (macOS 14–15), implementar `kage-worker-stt` (`whisper-rs` CoreML+Metal via IPC binário `stdin`/`stdout` com `idle_shutdown_secs`) e `ModelManager` com download resumível + verificação SHA-256.
  4. **Frontend React/TS Inicial (`apps/desktop/ui`):** lista de sessões, busca FTS5, player sincronizado via `asset:`, editor Tiptap para `notes.md` e janela HUD stealth.
- **Definition of Done (DoD):**
  - Recompilar e reinstalar `/Applications/KageKoe.app` via `just install-macos` preserva 100% das permissões TCC (Mic, Process Tap, Speech) sem novo prompt.
  - Em compartilhamento de tela inteira (OBS/Meet/Zoom) no macOS 15+/26 com `start_headless = true` ou após `Cmd+Shift+H` (`< 16 ms`), nenhuma janela do KageKoe é capturada.
  - `kage-worker-stt` executa Whisper `large-v3-turbo-q5_0` e encerra automaticamente após `idle_shutdown_secs`, devolvendo 100% da RAM/VRAM ao SO.
- **Comandos de Verificação:**
  ```bash
  ./scripts/setup-macos-codesign.sh
  just build-macos && just install-macos
  codesign --verify --deep --strict --verbose=2 /Applications/KageKoe.app
  codesign -d -r- /Applications/KageKoe.app
  cargo test --locked -p kage-core-stt -p kage-worker-stt
  ```

---

### Marco 2 — Model Router Unificado + Templates MiniJinja + Conversor Typst/DOCX + Scheduler + CLI `kage`

**Objetivo:** Transformar gravações em atas estruturadas com fusão estilo Granola, exportar PDFs/DOCXs sem ferramentas externas e automatizar backups/envios resilientes via `kage`.

- **Fatias Ordenadas:**
  1. **Model Router & Fila Durável (`kage-core-router`, `kage-core-storage`, `kage-core-stt`):** implementar `ResilientRouter`, `CircuitBreaker` com sonda única `HalfOpen`, `PrivacyProfile::AirGappedLocalOnly` inviolável, `SqliteRouterJobQueue` (`router_jobs`), `PipelineJobQueue` (`pipeline_jobs`), `SecretVault` (`OsKeyringVault` + `PortableAgeVault`) e clientes BYOK (`Deepgram`, `Soniox`, `Groq`, `OpenAI`, `Gemini`).
  2. **Summarizer (`kage-mod-summarizer`):** fusão prioritária `notes.md` + `transcript` + `SessionMetadata`, Map-Reduce para reuniões longas, seeding seguro e renderização `minijinja` + frontmatter YAML com roteamento LLM (`Anthropic`/`OpenAI`/`Gemini`/`Ollama`).
  3. **Conversor Universal (`kage-mod-converter`):** `comrak` -> `DocumentIr` -> `KageTypstWorld` (`typst` + `typst-pdf` com fontes `Inter` e `JetBrains Mono` embarcadas e sandbox estrito) + `docx-rs` + HTML sanitizado + TXT + SRT/VTT (modo pós-reunião e standalone).
  4. **Agendador / Workflows & CLI Externa (`kage-mod-scheduler`, `apps/cli` -> `kage`):** elaborar **RFC 08 (Workflows)** (§6.1.2) generalizando `export_jobs` em gatilhos e passos encadeados via `pipeline_jobs`; implementar `croner` + `chrono-tz`, catch-up coalescido, `fs2` lock, controle incremental SHA-256 (`export_artifact_hashes`), destinos `LocalFolder`/`S3Compatible`/`Sftp`/`WebDav`/`Webhook`, comando `kage run-scheduled-exports` e `LaunchAgent` user-level (`StartInterval = 300`).
- **Definition of Done (DoD):**
  - `AirGappedLocalOnly` bloqueia estruturalmente qualquer socket externo; `429`/`5xx`/offline aciona failover ou enfileira em `router_jobs` e reprocessa no retorno de rede.
  - `kage convert` gera PDF (`%PDF-1.7`, `< 100 ms`) e DOCX válidos sem Pandoc/LaTeX/LibreOffice/Chrome instalados; `#read("/etc/passwd")` em Markdown é escapado com segurança.
  - `kage run-scheduled-exports` executa catch-up único após suspensão simulada e pula 100% dos arquivos inalterados na segunda execução.
- **Comandos de Verificação:**
  ```bash
  just test-core && just verify-boundaries
  cargo test --locked -p kage-core-router -p kage-mod-summarizer -p kage-mod-converter -p kage-mod-scheduler -p kage-cli
  launchctl print "gui/$(id -u)/dev.miyake.kagekoe.exporter"
  ```

---

### Marco 3 — Integração de Calendários + Paridade Windows/Linux + Diarização Híbrida & Parakeet

**Objetivo:** Completar a automação contextual de reuniões por agenda, portar captura e stealth nativos para Windows e Linux, e ativar diarização multi-falante offline com memória de voiceprints e Parakeet.

- **Fatias Ordenadas:**
  1. **Calendários (`kage-mod-calendar`, `KageMacCalendar`):** implementar `EventKitCalendar` (`KageMacCalendar`), `GoogleCalendarProvider` (PKCE + `syncToken`), `OutlookGraphProvider` (PKCE + Delta Query + tratamento `AADSTS90094`), `ICloudCalDavProvider`, `ICalFeedProvider`, `RecurrenceExpander` (`rrule` + mapa Windows TZID -> IANA), deduplicação em 3 chaves, cache `calendar_*`, `MeetingAutomationEngine` (Auto-Start por chamada + Auto-Stop + `CalendarGlossaryBuilder`).
  2. **Diarização Híbrida & Parakeet (`kage-core-diarization`, `kage-worker-stt`, `kage-core-storage`):** integrar `pyannote-segmentation-3.0` + `WeSpeaker` ONNX (com isolamento em worker encerrável ou ciclo explícito de *unload* conforme `ADR-0006`), `SqliteVoiceprintStore` com bônus de `SpeakerHint` e EMA, busca híbrida `FTS5 + sqlite-vec` (RRF) e backend NVIDIA Parakeet TDT v2/v3 em `kage-worker-stt`.
  3. **Backends Windows & Linux (`kage-core-audio`, `apps/desktop`, `apps/cli`):** `WinWasapiBackend` (Process Loopback por PID + preenchimento de silêncio QPC) + `WDA_EXCLUDEFROMCAPTURE` + `WS_EX_TOOLWINDOW` + Task Scheduler + NSIS/ZIP; `LinuxPipeWireBackend` (`PW_KEY_STREAM_CAPTURE_SINK`) + `LinuxPulseAudioBackend` + `systemd --user` + AppImage/deb; CI `.github/workflows/ci-release.yml`.
- **Definition of Done (DoD):**
  - Reunião detectada via EventKit/Google/ICS pré-preenche `metadata.json`, injeta `hotwords` no STT, sugere início discreto ou inicia/encerra automaticamente em chamadas confirmadas e reconhece palestrantes recorrentes via `voiceprints`.
  - CI compila e executa `just test-core && just verify-boundaries` no macOS, Windows e Linux; drift temporal `LocalMic` vs `SystemAudio` no WASAPI `< 20 ms` em 5 minutos.
- **Comandos de Verificação:**
  ```bash
  cargo test --locked --workspace
  just lint
  # No Windows/Linux via CI ou alvo local:
  just build-windows  # ou just build-linux
  ```

---

### Marco 4 — Voice Studio (Voicebox) + Ditado Global + Gateway MCP/OpenAI + Criptografia Avançada

**Objetivo:** Entregar o ecossistema completo de síntese/clonagem de voz, editor timeline multi-track, ditado universal no SO, integração com agentes externos via MCP e proteção criptográfica opt-in de ponta a ponta.

- **Fatias Ordenadas:**
  1. **Ditado Global (`kage-mod-dictation`):** `CaptureMode::MicOnly` efêmero (zero gravação em `recordings/`), pílula flutuante não-ativável, guarda `IsSecureEventInputEnabled()`, snapshot/colagem/restauração de clipboard com `changeCount` e fallback amigável sem Accessibility.
  2. **Voice Studio 3 Camadas & Timeline (`kage-mod-voice-studio`):** Tier A (`EmbeddedOnnx` Kokoro-82M), Tier B (`SidecarSupervisor` gerenciando `uv` + FastAPI MLX/CUDA/CPU em `AppRuntimeDirs.runtimes_dir` com token efêmero + `idle_shutdown`), Tier C (`RemoteOrCloudApi`), clonagem ~10s via `kage-core-audio`+`vad`+`stt`, fluxo *Meeting-to-Podcast* via porta `PodcastScriptGenerator`, e mixer multi-track (`symphonia`, `rubato`, sidechain ducking, `-16 LUFS`, MP3 `CHAP`/`CTOC` e M4B `chpl`/`tx3g`).
  3. **Gateway Local OpenAI & MCP (`kage-mod-mcp`):** servidor `axum` em `127.0.0.1:17495` (proteção DNS Rebinding/Host + Bearer), endpoints `/v1/audio/speech` + `/v1/profiles/*`, e servidor `rmcp` (`stdio` via `kage mcp stdio` + Streamable HTTP `/mcp`) com as 10 Tools, 5 Resources e 2 Prompts.
  4. **Criptografia Opt-In (`kage-core-storage`, `kage-core-audio`, `apps/cli`):** habilitar feature `encrypted-db` (SQLCipher) e streaming `age` X25519 direto para `audio.wav.age.part` → `audio.flac.age` (ou `.opus.age.part` opcional) + comandos `kage vault {encrypt-db, decrypt-db, encrypt-session, rotate-keys}` e gancho `.githooks/pre-commit`.
- **Definition of Done (DoD):**
  - Ditado global cola texto transcrito em qualquer editor no macOS/Windows restaurando o clipboard original e respeita campos `SecureInput` sem vazar senhas.
  - Clonagem zero-shot de 10s + geração de podcast M4B/MP3 a partir de `summary.md` executam sem reter RAM/VRAM após `idle_shutdown`.
  - Cliente MCP (`rmcp` in-memory e `stdio`) lista 10 tools/5 resources e executa `kage_search_transcripts` e `voice_synthesize`; sessão confidencial gera zero bytes plaintext em disco e passa round-trip `age`/SQLCipher.
- **Comandos de Verificação:**
  ```bash
  just test-core && just verify-boundaries
  cargo test --locked -p kage-mod-dictation -p kage-mod-voice-studio -p kage-mod-mcp
  cargo test --locked -p kage-core-storage --features encrypted-db
  kage mcp stdio --check
  ```

---

## 6. Governança, Revisão & Próximos Passos

### 6.1 Decisões do Mantenedor (aceitas em 2026-12-05)

| Papel / Eixo | Ponto Decidido | Decisão & Status |
| :--- | :--- | :--- |
| **Cli Split (`kage` vs `KageKoe --headless`)** | `apps/cli` (`kage`) como binário separado no Anel Externo para `run-scheduled-exports`, `mcp`, `voice`, `convert` em vez de flag `--headless` no binário Tauri. | **`apps/cli` (`kage`):** evita carregar WebKit/AppKit/GTK em jobs cron de 5 min e em `mcp stdio`. ✅ *Aceito (2026-12-05) — [ADR-0004](../adrs/0004-cli-split-and-swiftpm-partitioning.md).* |
| **Criptografia Padrão (`confidential_only` vs `always`)** | Sessões iniciam em texto/áudio legível (compatível com Obsidian/Finder), cifrando apenas sessões confidenciais. | **`confidential_only`:** preserva UX Filesystem-First e FileVault/BitLocker no uso comum, ativando `age` streaming sob demanda. ✅ *Aceito (2026-12-05) — [ADR-0005](../adrs/0005-unified-sqlite-single-writer-opt-in-encryption.md).* |
| **OAuth Client IDs (`Q2` da RFC 05)** | *BYO Client ID* (Google/Entra) via `config.toml` / UI; nenhum ID embutido no build. | **BYO Client ID via UI/config:** evita embutir segredos no repositório mantendo EventKit como caminho instantâneo no macOS. ✅ *Aceito (2026-12-05) — [ADR-0008](../adrs/0008-hybrid-calendar-integration.md).* |
| **Inferência Automática de `language_hint` (`Q1` da RFC 05)** | Override manual por calendário + fallback global; sem inferência automática. | **Override por calendário + fallback global:** evita classificações erradas em empresas multinacionais. ✅ *Aceito (2026-12-05) — [ADR-0008](../adrs/0008-hybrid-calendar-integration.md).* |

### 6.1.1 Desvios Registrados Durante a Implementação (Marco 0, fatias 1–4)

*(Nota: os desvios estruturais abaixo relativos a `sessions_fts`, `CommandBus::send` e `KageMacFFI` já foram incorporados diretamente às §§1.2, 2.3 e 3.3 desta RFC.)*

| Ponto da RFC | Desvio Aplicado | Motivo |
| :--- | :--- | :--- |
| §3.3 `sessions_fts` | A tabela FTS5 **não** declara a coluna `session_id`; o id da sessão é obtido por `JOIN sessions ON sessions.rowid = sessions_fts.rowid`. | Em FTS5 com conteúdo externo (`content='sessions'`), cada coluna é lida pelo **mesmo nome** na tabela de conteúdo. `sessions` usa `id`, então `session_id` quebraria `snippet()` e leituras de coluna. O trigger de update também passa a disparar só quando colunas pesquisáveis mudam. |
| §2.3 `CommandBus::send` | Retorna `Result<(), CommandBusClosed>` (com o `CoreCommand` não entregue em `Box`) em vez de `SendError<CoreCommand>`. | `CoreCommand` é grande (lint `clippy::result_large_err`); o comando continua recuperável pelo chamador. |
| RFC 04 `SessionStore::finalize_session` | Retorna `FinalizedSession` (paths de áudio/transcripts + contagem de segmentos) em vez de `()`. `search_hybrid` fica para o Marco 3, junto com `sqlite-vec`. | O orquestrador precisa desses paths para publicar `CoreEvent::SessionCompleted` sem reler o disco. |
| §1.2.4 `KageMacFFI` | É um alvo **C** (`kage_ffi.h` + `kage_ffi.c`, somente libc) em vez de Swift sobre `Foundation`. Os protótipos das funções ficam em `native/macos-bridge/include/kage_mac_audio.h`; a ponte é linkada pelo `build.rs` de `kage-core-audio` só com a feature `macos-process-tap`. | Os tipos do ABI (`KageTapStartConfig`, callbacks, enums de status) ficam visíveis ao Swift e ao Rust a partir de uma única fonte, sem nenhum framework Apple. A feature desligada por padrão mantém `cargo test -p 'kage-core-*'` compilável em qualquer SO. |
| RFC 01 §3.3 `AudioCaptureBackend` | A trait passou a ser **síncrona** (`start(&CaptureConfig, CaptureSinks)` / `stop()`), e o backend recebe os produtores SPSC e um `BackendEventSink` em vez de produzir `AudioFrame`s. `stop()` garante que nenhum callback roda após o retorno. | Os backends são threads/callbacks nativos; o `async` não trazia nada e complicava o contrato de "nenhum callback após stop". |
| RFC 01 §3.3 anel `rtrb` | Os elementos do anel são `PcmPacket`s de tamanho fixo (1024 amostras) com `sample_rate_hz`/`channels`/`host_time_ns` **em banda**, em vez de `f32` soltos. | Uma troca de dispositivo muda a taxa ou o número de canais no meio do fluxo; com o formato em banda, o consumidor nunca reinterpreta amostras antigas com o formato novo. |
| RFC 04 §3.1.4 formato em disco | A primeira versão grava `audio.wav` PCM 16-bit a 48 kHz, estéreo `[mic, sistema]` (mono em `MicOnly`); o Opus fica para depois, atrás da feature `opus-recording`. O cabeçalho WAV é reescrito a cada flush (1 s). | Evita a dependência de CMake/libopus no Marco 0. Com o cabeçalho sempre atualizado, um crash perde no máximo cerca de 1 s, mesmo sem reparo. Em seguida §6.1.2 definiu **FLAC** (`flacenc`) como conversão final padrão. |
| RFC 01 §3.1.2 microfone | O microfone é selecionado **explicitamente** (`MicDeviceSelection`: `auto` / `default` / UID; ABI v3), em vez de seguir o padrão do sistema. Em `auto`, se o padrão for Bluetooth, usa o mic embutido. Inclui watchdog de vida dos streams (ABI v2) e preenchimento de lacunas pelo relógio do host. | Teste em hardware (Sony WH-1000XM5): abrir o mic HFP do fone reconfigurou a saída e derrubou o tap (~2,6 s) e o `AVAudioEngine` (0 frames). A RFC já pedia "preservar A2DP"; agora isso é garantido no código. |
| RFC 01 §3.1.2/§3.1.1 mic e relógio | O microfone é capturado por **IOProc HAL direto** no dispositivo escolhido (sem `AVAudioEngine`). O Aggregate Device do tap é ancorado nos **alto-falantes embutidos** (com fallback para a saída padrão em Macs sem alto-falante), em vez de na saída padrão. | O `AVAudioEngine` abre o mic padrão (HFP) ao acessar `inputNode` e entrou em loop de reinícios. Ancorar na saída padrão fazia a taxa cair para 16 kHz em HFP e causava uma quebra audível a cada troca de saída. Com o relógio embutido, a troca de saída não exige reconstrução. |
| §6.1.2 conversão FLAC | A conversão `audio.wav` → `audio.flac` vive em **`kage-core-storage`** (`audio_codec.rs`, chamada por `finalize_session` e pela recuperação), e não em `kage-core-audio`. Ela é feita em streaming (`flacenc`, memória constante) e verificada amostra a amostra por um decoder independente (`claxon`) antes de apagar o WAV; falha na conversão não é fatal e mantém o WAV. | O ponto natural é o fim da sessão, que já pertence ao storage (junto com o reparo do `.wav.part`). Assim a recuperação após crash (reparo → finalização → FLAC) fica num único lugar, sem criar dependência storage → audio fora do DAG. |
| RFC 04 `recover_on_startup` | Arquivos `.part` modificados há menos de 30 s são tratados como gravação ativa de outro processo e não são tocados (`RecoveryReport.skipped_active_parts`). | Evita que `kage-core doctor` rodado durante uma gravação da GUI trunque o áudio em uso. |
| Orquestrador / `CommandBus` (fatia 4) | O orquestrador de sessão é uma API direta, `kage_core_cli::recording::{start, ActiveRecording::{pump, stop}}`, que publica `SessionStarted`/`TranscriptSegmentReady`/`SessionCompleted` no `EventBus`; o `kage-core record` a chama sem passar por `CoreCommand::StartSession`/`StopSession`. Com Apple Speech, os canais passam por um `SequentialRecognizer` único em vez de um `LiveTranscriber` por canal: "ao vivo quando livre" (a fala é reconhecida em streaming, com parciais, se o reconhecedor está livre; a fala sobreposta de outro canal espera acumulando áudio; falha ao vivo é refeita uma vez com a fala inteira). A transcrição é opcional: sem permissão de fala, a sessão grava só o áudio. | Uma CLI de um processo e uma sessão não ganha nada com um ator de comandos. O ator que traduz `CoreCommand` para essa API entra no Marco 1, quando hotkeys/UI precisarem dele. O `SFSpeechRecognizer` cancela tarefas paralelas (erro 301, rodada 8 do handoff). |
| §1.2.3 preset de reunião | `meeting_default().max_segment_ms` passou de 25 s para **10 s** (decisão do mantenedor, 2026-12-10). O preset de ditado (20 s) não mudou. | Na transcrição ao vivo o texto só sai no fim de cada segmento; fala contínua levava até ~25 s para aparecer, lento demais para responder perguntas numa entrevista. O corte não perde áudio. O passo seguinte é a legenda parcial "ao vivo quando livre" (handoff, "Latência"). |
| Lote 1 — T01 `transcribe` / T05 router / T06 storage v2 / T12 RFC 08 | **Sem desvios funcionais da RFC 07.** Adições aderentes: (a) `transcribe` usa um motor STT **injetado** (`SttEngine`) e um detector de VAD por canal, com a lógica (decode `.wav`/`.flac` via `claxon`, split de canais, reamostragem só p/ 16 kHz) em `kage_core_cli::transcription`; (b) `PipelineJobQueue` (T06) implementa exatamente as colunas de `pipeline_jobs` da §3.3; (c) `ResilientRouter` (T05) implementa `execute` com retry/`Retry-After` e a porta `DurableJobQueue` (§7.1), com `InMemoryJobQueue`; o SQLite fica p/ a onda 2. | A lógica OS-independente do `transcribe` precisa de decodificação FLAC (claxon, já no DAG do storage); a injeção do STT permite testes sem Apple Speech. A fila durável do router, conforme §7.1, é definida aqui e implementada em SQLite por `kage-core-storage` na onda 2. |
| Lote 2 — T02 `models` / T03 conversor / T07 summarizer / T11 SecretVault | **Desvios menores/aderentes:** (a) T02 inclui `silero-vad-v5` com SHA por **trust-on-first-use** (o `fetch-vad-assets.sh` não fixa SHA em claro); **Whisper fica fora** do catálogo sem SHA oficial verificável (pendência). (b) T03: PDF/DOCX devolvem `NotSupported` (a T04 os implementa); o `DocumentIr` é próprio e desacopla comrak dos renderizadores. (c) T07: `LlmClient` é a porta injetada (mock nos testes); a crate não usa rede nem storage. (d) T11: `PortableAgeVault` cifra `secrets.vault.age` por **passphrase** (age+scrypt); `OsKeyringVault` usa keyring v3 com service `dev.miyake.kagekoe`; testes de Keychain `#[ignore]`. | As decisões seguem a RFC 06 §6 e a §3.2.x; o SHA do silero fica condicionado ao mesmo TOFU do script (não inventamos digest); Whisper exigiria baixar/pinar o modelo (decisão do mantenedor). |
| Lote 3 — T04 PDF Typst / T08 scheduler / T09 calendário / T10 `SpeechAnalyzer` | **(a) T04:** `typst =0.15.1`/`typst-pdf =0.15.1` e fontes Inter 4.1 e JetBrains Mono 2.304 (OFL 1.1) embutidas; o `World` não tem raiz de leitura em `<templates_dir>/pdf/` nem em diretórios de sessão (RFC 04 §3.3.2): só enxerga arquivos passados em memória (mais estrito). `render_pdf` devolve `Result<Vec<u8>, PdfError>`; `escape_typst_text` e o emissor `DocumentIr` → Typst ficam para a onda 2. **Limites do Typst (risco #7):** sem timeout nem limite de memória; `plugin(bytes(...))` executa WASM do próprio documento (sem I/O); interner global de `FileId` com teto de 65.535 caminhos únicos por processo (pânico depois); cache do `comemo` cresce sem `evict`. **(b) T08:** sem contradição com a RFC 08; adiciona `CatchUpPolicy.grace` (padrão 5 min), porque a RFC 04 §3.4.2 trata todo `next_run_at <= now` como catch-up e pegaria o disparo normal de um loop de 30–60 s; dois itens que gerem o mesmo caminho de destino falham em vez de se sobrescreverem; `ArtifactHashStore` é síncrona. **(c) T09:** `regex@1.11`, `url@2.5` e `sha2` fora da tabela do §1 (estão na RFC 05 §8); `CalendarProvider` sem `sync_events`/`subscribe_changes` por ora; regex da RFC 05 §3.4 citava `zoom.gov`, usa-se `zoomgov.com`; fallback por `VTIMEZONE` (§3.3, item 4) não implementado (TZID desconhecido vira UTC com aviso); `http://` rejeitado nos links; `RECURRENCE-ID;RANGE=THISANDFUTURE` e `EXRULE` ignorados. **(d) T10:** ABI do Speech sobe de 1 para 2 (parâmetro `backend`, `kage_speech_backend_available`, `kage_speech_install_locale_assets`); política `Auto` no Rust (testável sem hardware); download de assets **só explícito** (RFC 02 §3.2 falava em download em background); um `SpeechAnalyzer` por fala com `modelRetention: .lingering`; `kage_speech_preferred_backend_name` não implementada. | **T04:** o `World` em memória elimina a classe inteira de leitura do disco real; os limites são do próprio Typst e precisam de worker encerrável com timeout (T21). **T08:** o `grace` evita falso catch-up. **T09:** as dependências vêm do próprio desenho do módulo na RFC 05; a ausência de `sync_events` e do fallback por `VTIMEZONE` espera OAuth/CalDAV e o cache `calendar_*`. **T10:** a política no Rust permite testar a seleção sem Apple Speech; "sem download implícito" é o critério da tarefa. |
| Onda 2, lote 4 — T13 emissor/DOCX/`kage convert` / T14 filas SQLite / T17 `kage-worker-stt` / T20 CI e diagramas | **(a) T13:** o `DocumentIr` é achatado (parágrafos, itens e células são texto puro), então o emissor Typst e o DOCX usam um `RichDoc` próprio (`typst_emit/rich.rs`, relê o Markdown com `comrak`), em vez do IR da RFC 04 §3.3.1; o `escape_typst_text` escapa **toda** pontuação ASCII (superconjunto da lista da RFC 04 §3.3.2), código inline e em bloco vão por `#raw("…")` e nunca por crases; DOCX com `docx-rs =0.4.22` (`default-features = false`), corpo em Calibri e código em Consolas, saída não determinística byte a byte; imagens viram `[imagem: alt]`; URL só `http`/`https`/`mailto` até 2.000 bytes; orçamento global de 2 milhões de nós e 64 MiB; novo binário `kage` (`apps/cli`, pacote `kage-cli`). **(b) T14:** `ArtifactHashStore` (com `ArtifactKey`, `ArtifactRecord` e `ArtifactStoreError`) sobe do scheduler para `kage-core-bus`, por decisão do mantenedor; migração `core_storage` v3 cria `export_artifact_hashes` **sem** a FK para `export_jobs` (a tabela ainda não existe e `job_id` também aceita um `workflow_id` da RFC 08); `kage-core-storage` passa a depender de `kage-core-router` (consta da tabela do §1); `Database` ganha `write_blocking`/`read_blocking` porque a porta é síncrona. **(c) T17:** protocolo IPC com quadro `len u32 LE` + `tipo u8` (a RFC 02 §4.1 previa cabeçalho de 8 bytes com `magic`); mensagens extras `Ready` e `Error { kind }`; o worker usa threads e `std`, sem `tokio` (a tabela do §1 listava `tokio`); `libc` (SIGTERM/SIGKILL) e `serde_json` entram em `kage-core-stt`, fora da tabela; `kage-core-stt` depende de `kage-worker-stt` (que tem dev-dependency de volta); `whisper-rs =0.16.0` atrás da feature `whisper`, desligada por padrão; falha fatal do worker chega ao router como `Transient`, porque `ProviderFailure` não tem variante "indisponível"; `max_rss_mb` e `hotwords` como `initial_prompt` ficaram de fora. **(d) T20:** ações `actions/checkout@v4` e `actions/cache@v4` por tag major, não por SHA; nada validado por linter de Actions. | **T13:** cumprir a cobertura de formatação pedida exigia um IR rico, e `ir.rs`/`markdown.rs` ficavam fora da área; promover o `RichDoc` ao `ir.rs` é pendência. **T14:** a trait no core é a única forma de o storage a implementar sem depender de módulo (opção (a) do mantenedor). **T17:** o protocolo mais simples atende ao critério da tarefa; o ciclo de crates é permitido pelo Cargo, e uma crate `kage-worker-protocol` o desfaria. **T20:** sem rede, o subagente não resolveu SHAs de ações. |
| Onda 2, lote 6 — T18/T19/T22/T23/T26/T27/T28/T29/T30 | **(a) T29:** `TranscriptSegment` ganha `language: Option<String>` (BCP-47) e o DDL de `transcript_segments` (§3.3) ganha `language TEXT` anulável (migração `core_storage` v4); `SttStreamEvent` não leva idioma (vem de quem monta a sessão do canal). **(b) T26:** crate nova `kage-worker-protocol` (core, folha: `serde`, `serde_json`, `thiserror`), fora da tabela do §1; `kage-core-stt` depende dela e não mais do `kage-worker-stt`; a linha `kage-worker-stt` do §1 lista `serde_json`/`tokio`/`kage-core-bus`, que o worker não usa. **(c) T27:** `DocumentIr` estruturado, com tarefas como `ListItem.checked`, imagem inline e sem `TimestampRef`/`timed_segments` (RFC 04 §3.3.1). **(d) T19:** `tracing`, `tracing-subscriber` e `regex` em `kage-core-cli`, fora da tabela; JSON e rotação próprios (sem `tracing-appender`); o `kage` depende de `kage-core-cli` (lib). **(e) T22:** ABI do Speech v3 (RFC 02 §3.5), com `KAGE_SPEECH_ERR_NO_SPEECH = -8`. **(f) T28:** só a análise ganhou canal limitado; o disco continua síncrono no laço (RFC 01 §3.3.1 previa dois MPSC); a fila descarta o bloco novo. **(g) T23:** `SttEngine::failure` (falha do STT não grava transcript parcial); worker aquecido antes de criar a sessão. **(h) T30:** o CI não usa `actions/checkout` (repositório SHA-256). | **T29/T26/T27:** decisões do mantenedor (idioma por segmento) e do orquestrador por delegação (lote 4). **T19:** só o que estava no cache offline. **T28:** o disco síncrono é o que garante o AGENTS.md §3 ("disco antes da análise"). **T30:** o `actions/checkout` faz `git init` em SHA-1. |
| Onda 2, lote 5 — T15 `kage-mod-llm` / T16 bleed gate / T21 PDF isolado / T24 anti-perda / T25 contrato da fila | **(a) T25:** a trait `DurableJobQueue` usa `claim_due_jobs(domain, limit, now_ms, lease_until_ms)` e `mark_*`/`schedule_retry(&JobLease, …)` (RFC 02 §7.1 previa `lease_duration: Duration` e `job_id`); fencing por `attempts` + `lease_until_ms`, sem migração; lease vencido vai direto a nova posse ou a `dead_letter` (§6.5), e só o `doctor` faz `InProgress` → `Pending`; `ProviderFailure::Unavailable` não existe na taxonomia da §6.4 (failover imediato, conta como `Transient` no circuito); a chave de idempotência é `exec-{domínio}-{agora_ms}-{uuid}`, não `sha256(domain+session+chunk)` (§6.6). **(b) T24:** continua um laço único de ingestão (a RFC 01 §3.3 descreve canais MPSC separados para disco e análise), agora com a ordem disco → análise e `catch_unwind`; um sink lento ainda atrasa a drenagem (T28). **(c) T21:** protocolo próprio do PDF no formato de quadro da T17; `PdfError` ganha `Timeout`, `MemoryLimit`, `WorkerUnavailable` e `WorkerFailed`; `libc` entra no converter; a configuração entra por `RustDocumentConverter.with_pdf_engine(...)`. **(d) T16:** bleed gate na CLI, antes do STT (contorna o P0 do `assign_speakers`), com referência do sistema em −300/+80 ms e decisão por fala inteira (a RFC 02 §5.2 fala em razão por janela de 40 ms). **(e) T15:** o router roteia `ChatRequest`/`ChatResponse` por chamada do map-reduce (a RFC 02 §7.4 previa `SummaryRequest`/`SummaryOutput`); crate nova `kage-mod-llm` fora da tabela do §1 (decisão do mantenedor), com `reqwest =0.12.28` e `zeroize =1.9.2`; o summarizer passa a depender de `kage-core-storage` e de `kage-mod-llm`; Ollama só é local com URL de loopback e modelo que não seja `*-cloud`. | **T25:** a assinatura com `now_ms` e `&JobLease` é o que permite testar o contrato e impedir que um dono antigo altere o job. **T24:** separar a análise num thread exige mudar a CLI; ficou para a T28. **T21:** reaproveita o formato já testado da T17. **T16:** a decisão por fala inteira evita cortar a voz própria no meio. **T15:** cada chamada do map-reduce precisa do próprio failover. |
| Onda 2, lote 8 — T35 parser YAML / T37 CLI e STT / T38 lacunas no `ingest.rs` / T39 manifestos e CI | **(a) T35:** o parser YAML da tabela do §1 (`serde_yml = "0.0.12"`) vira `serde-saphyr =3.1.0` (só a feature `deserialize`), no converter e no summarizer, porque `serde_yml` e `libyml` são *unsound* e sem manutenção, sem versão corrigida (Dependabot #1 e #2); transitivas novas: `granit-parser`, `annotate-snippets`, `encoding_rs_io`, `unicode-width`. Compatível com o `serde_yml` nos casos testados (só `true`/`false` são booleanos, `0755` e `1_000` ficam texto, `<<` é chave comum), com teto de 256 KiB e orçamento baixo de aninhamento, aliases e nós contra entrada hostil. **(b) T38:** `kage-core-audio` ganha `StreamResampler::{new_delay_compensated, owed_frames, process_silence, output_delay_frames}` e `IngestReport::pending_peak_samples`; o reamostrador do disco também passou a ser compensado, e a lacuna de uma trilha é paga em pedaços de ~1 s, intercalados com a outra trilha. O disco continua síncrono no laço (RFC 01 §3.3.1). **(c) T37:** `has_speech` sobe para `kage-core-stt` (`speech_text`), reexportado pela CLI; `stream_notice` vira módulo da lib `kage_core_cli`. **(d) T39:** 6 dependências declaradas e não usadas saem (scheduler, voice-studio, dictation, mcp); `actions/cache@v4` → `@v6` (Node 24). **Alertas do `zip` dispensados** (rota D, 2026-12-21): `docx-rs` 0.4.22 exige `zip ^8.6.0` e os avisos são só de leitura/extração, que o código não usa. | **T35:** não há versão corrigida do `serde_yml`; o `serde-saphyr` é Rust puro sem `unsafe`. **T38:** sem compensar os dois reamostradores, a análise e o arquivo ficariam 11–15 ms fora de fase, e a lacuna inteira em memória chegava a 588 MiB (20 min). **T37/T39:** higiene e testes no CI Linux. **`zip`:** o fix exigiria vendorizar o `docx-rs`; reavaliar quando ele publicar uma versão com `zip` 9. |
| Onda 2, lote 9 — T40 mic padrão / T41 VAD de energia / T42 aviso de zeros | **(a) T40:** `MicDeviceSelection` passa a ter `default` como padrão (RFC 01 §3.1.2 preservava o A2DP); a troca de taxa e a queda do mic continuam detectadas pelo watchdog de 500 ms, sem os listeners de `NominalSampleRate` e `DeviceIsAlive` da RFC 01 §3.1.3. **(b) T41:** o piso do `EnergyVad` só sobe com som estacionário (P90 − P10 ≤ 6 dB em 2 s). **(c) T42:** o watchdog de silêncio ganha uma segunda janela (10 s de zeros recebidos depois de som), que a RFC 01 §3.1.4 evitava para não dar falso positivo; por isso o texto é neutro. | **T40:** decisão do mantenedor (§6.1.2). **T41:** fala contínua era aprendida como ruído e a transcrição parava. **T42:** o sistema zerou no meio de uma sessão real sem nenhum aviso. |
| Onda 2, lote 10 — T43 assinatura / T44 ator de sessão / T45 detalhe e marcadores / T46 configuração | **(a) T43:** os scripts da RFC 06 §3.3 e §4.2 mudam: sem `-legacy` e sem senha do Keychain por variável, partition list só na nossa chave, troca com backup e restauração, e processos encerrados só com `TERM`. **(b) T44:** `CoreEvent` ganha `TranscriptPartial`, `SessionWarning`, `SessionFailed` e `CommandRejected`; o encerramento espera a transcrição por até 30 s. **(c) T45:** `bookmarks.json` (versão 1) entra na pasta da sessão, e o detalhe devolve também marcadores, áudio e avisos. **(d) T46:** seções novas `[recording]` e `[vad]` no `config.toml`. O `language_hint` da sessão vence o `config.toml` nos dois canais (ADR-0008). | **T43:** a versão da RFC podia duplicar o certificado, esconder falhas e perder o app anterior. **T44:** o app precisa de legenda ao vivo e de saber por que uma sessão falhou; uma transcrição travada prenderia o encerramento. **T45:** a RFC tinha o evento, mas nenhum arquivo. **T46:** um app aberto pelo Finder não recebe variáveis de ambiente. |
| Onda 2, lote 11 — T52 trava de sessão / T48 `KageMacStealth` | **(a) T52:** `SessionStore` ganha `hold_session`, e cada sessão viva tem uma trava em `_system/session-locks/`; o relatório da recuperação ganha `sessions_in_use`. **(b) T48:** a C-ABI da RFC 01 §3.5.4.B muda: `protect_window(ptr)` sem `floating_hud`, `hide_all`, `share_state()` com o valor "desligado", mais o HUD e o observador com callback. `avconferenced` sai da regra de detecção. Ligar o observador só com janela visível fica com o Rust. | **T52:** a recuperação fechava sessões que outro processo ainda transcrevia ou convertia. **T48:** o HUD virou nativo (decisão de 2026-12-28), e `avconferenced` roda mesmo com a máquina ociosa. |
| Onda 2, lote 11 — T47 casca Tauri | O app fica fora do workspace, com `Cargo.lock` próprio. Janela `hud` só no Swift, não no `tauri.conf.json`. CSP sem `127.0.0.1:*`; `asset:` liberado arquivo a arquivo; WebView sem permissões de atalho, tray ou janela. `panic_hide` chama `kage_stealth_hide_all`; `toggle_hud_window` fica para a T50. `kage://stealth-state` não existe; entram `kage://session-state` e `kage://core-events-lost`. `save_manual_notes` exige `expected_sha256`. Sem permissão de fala, grava só o áudio. | O CI do Linux não precisa do WebKitGTK. Nada usa o loopback ainda, e a interface não precisa mostrar janelas nem registrar atalhos. O pedido de fala atrasaria o início da gravação. |
| Onda 2, lote 12 — T50 legenda / T49 janela principal | **(a) T50:** a legenda é desenhada em Swift; a C-ABI ganha `kage_stealth_hud_set_text`, e não há `toggle_hud_window`: mostrar e esconder é só pelo menu. **(b) T49:** notas em campo de texto simples, sem Tiptap; a WebView só navega em `tauri://localhost`; entram o evento `kage://closing` e o comando `notes_settled`, para salvar as notas em até 2 s ao sair. | **T50:** o HUD nativo foi decidido em 2026-12-28. **T49:** o campo simples preserva o Markdown partilhado com o Obsidian, e sem o aviso de saída as últimas notas se perdiam. |
| Onda 2, lote 13 — T51 bundle | O app e o `kage-core` levam `com.apple.security.cs.disable-library-validation`, que a RFC 06 §4.6 omitia; o `kage` fica sem entitlements, e o de calendário sai. Em troca, no bundle a ONNX Runtime só carrega se for do root e de mais ninguém (`library_trust.rs`), e variáveis, `config.toml` e `_system/` não a trocam. O `.app` é montado por `scripts/build-macos.sh`, sem a CLI do Tauri. | Sem Team ID, o macOS recusa a biblioteca com Hardened Runtime (medido em 2026-12-30). Sem a regra do root, uma cópia do app com a biblioteca trocada poderia herdar a permissão do microfone. |
| Decisões sobre o lote 4 (2026-12-15, delegadas pelo mantenedor ao orquestrador) | **Aceitos:** `libc` e `serde_json` em `kage-core-stt` (supervisor do worker e catálogo de modelos), o protocolo IPC da T17, o `Transient` provisório da falha fatal do worker e as ações por tag major. **A desfazer:** o ciclo stt ↔ worker (crate `kage-worker-protocol`, T26), o `RichDoc` paralelo ao IR (promover ao `ir.rs`, T27) e o contrato frouxo de `DurableJobQueue` (T25, que também cria `ProviderFailure::Unavailable`). **Contrato:** `AGENTS.md` §2 passa a listar `kage-worker-stt`; o §3 fica explícito ("bloco no `.wav.part` antes da análise; falha ou pânico da análise não para a gravação"), e a T24 faz o código cumprir. **Build:** `opt-level = 3` no perfil dev para as crates quentes do Typst. | O protocolo e as dependências pequenas funcionam e custam pouco. O ciclo de crates, o IR duplicado e o contrato da fila ficam mais caros a cada consumidor novo (T15, T23, workflows), então são corrigidos agora, enquanto a fila não tem consumidor. Hoje a análise recebe o bloco antes do disco e um pânico do VAD derrubaria a thread de ingestão, o que contradiz o próprio `ingest.rs`. O `opt-level` levou os testes `emit_pdf` em debug de 8,00 s para 0,61 s, com cerca de 20 s a mais só no primeiro build. |

### 6.1.2 Decisões Adicionais do Mantenedor (2026-12-06)

| Eixo | Decisão | Consequência no Roadmap |
| :--- | :--- | :--- |
| **Formato final do áudio** | **FLAC** sem perdas (estéreo `L = mic`, `R = sistema`, 48 kHz/16-bit, cerca de 300–380 MB/h). A gravação continua em `audio.wav.part` (à prova de crash, zero CPU no caminho RT) e é convertida para `audio.flac` ao finalizar a sessão, com verificação antes de apagar o WAV. | Substitui o Opus como padrão (§1.2.1 e §3.5 já atualizados); o Opus continua opcional para exportação/podcast. Encoder 100% Rust (`flacenc`). `recover_on_startup` repara o `.wav.part` e a conversão roda em seguida. |
| **Transcrição em tempo real** | Streaming **por canal** (mic/sistema) a partir do `AnalysisSink` (16 kHz mono) para **Apple Speech** (on-device, primeiro) e para os provedores de nuvem **Deepgram / AssemblyAI**, **OpenAI Realtime** e **Gemini Live** (BYOK via `SecretVault`), com failover pelo Model Router. O disco continua gravando primeiro (anti-perda). | Apple Speech fecha o Marco 0 (fatia 4). Os adaptadores de nuvem em streaming entram logo depois (abertura do Marco 2, junto do `ResilientRouter`), respeitando `PrivacyProfile::AirGappedLocalOnly`. |
| **Dispositivos de captura** (2026-12-24) | Gravar a **entrada e a saída padrão do sistema**, headset incluído, também quando elas mudam durante a sessão. | Substitui, como padrão, a política `auto` da RFC 01 §3.1.2 e da §6.1.1 (evitar o mic Bluetooth para preservar o A2DP); `auto` e UID continuam como opção. Custo aceito: o mic do fone o põe em HFP (mono, qualidade de chamada). Implementação na T40 (lote 9). A saída já era coberta pelo tap global. |
| **Workflows personalizados** | Motor genérico de workflows: **gatilhos** (cron, fim de sessão, tag, evento de calendário, manual) e **passos encadeados** (resumir, converter, exportar, prompt LLM, webhook), declarados em TOML e duráveis via `pipeline_jobs`. Especificação na [**RFC 08**](08-workflows.md). | Generaliza o `kage-mod-scheduler` (RFC 04 §3.4) no Marco 2. As exportações agendadas viram um caso particular de workflow. |

### 6.2 Rollback, Teardown e Critérios de Aceitação desta RFC

- **Rollback de Arquitetura:** O Marco 0 (fatias 1–3 concluídas, fatia 4 em validação) mantém isolamento estrito via `just verify-boundaries` e migrações versionadas por componente em `schema_migrations`. Cada marco subsequente pode ser revertido ou desativado via feature flag sem corromper o workspace `~/Meetings/` nem o `_system/index.sqlite`.
- **Critérios para Transição `Draft -> Accepted`:**
  1. ✅ Aprovação explícita dos 4 pontos da Seção 6.1 pelo mantenedor (`miyake-san`) e formalização dos ADRs `0004`–`0008` em `docs/adrs/` (concluído em 2026-12-05).
  2. ✅ Limpeza do placeholder em `crates/core/kage-core-cli/src/main.rs` e particionamento de `native/macos-bridge/Package.swift` na abertura do Marco 0 (concluído em 2026-12-05).
  3. ⬜ Geração dos diagramas editáveis correspondentes em `docs/architecture/diagrams/` (único item pendente).

---

## 7. Referências Técnicas & Fontes Web

As decisões arquiteturais, contratos nativos, algoritmos de segurança e escolha de crates desta RFC são sustentados pelas seguintes documentações oficiais, especificações e repositórios de referência:

### 7.1 Projetos Open-Source de Referência (Benchmark & Licenciamento)
- **Biscotti** (inspiração *clean-room* — PolyForm Perimeter 1.0.1): [github.com/scosman/Biscotti](https://github.com/scosman/Biscotti)
- **Humla** (MIT): [github.com/michaelwilhelmsen/humla](https://github.com/michaelwilhelmsen/humla)
- **Voicebox** (MIT): [github.com/jamiepine/voicebox](https://github.com/jamiepine/voicebox)
- **Anarlog** (MIT community): [github.com/fastrepl/anarlog](https://github.com/fastrepl/anarlog)
- **Meetily** (MIT community): [github.com/Zackriya-Solutions/meetily](https://github.com/Zackriya-Solutions/meetily)

### 7.2 Plataformas Nativas (macOS, Windows, Linux) & Tauri v2
- **Core Audio Process Tap (`AudioHardwareCreateProcessTap` & `CATapDescription`):**
  - [`AudioHardwareCreateProcessTap(_:_:)` — Apple Developer](https://developer.apple.com/documentation/coreaudio/audiohardwarecreateprocesstap(_:_:))
  - [`CATapDescription` — Apple Developer](https://developer.apple.com/documentation/coreaudio/catapdescription)
  - [`NSAudioCaptureUsageDescription` — Apple Developer](https://developer.apple.com/documentation/bundleresources/information_property_list/nsaudiocaptureusagedescription)
- **Apple Speech On-Device (`SpeechAnalyzer` / `SpeechTranscriber` & `SFSpeechRecognizer`):**
  - [`SpeechAnalyzer` — Apple Developer](https://developer.apple.com/documentation/speech/speechanalyzer)
  - [`SpeechTranscriber` — Apple Developer](https://developer.apple.com/documentation/speech/speechtranscriber)
  - [`SFSpeechRecognizer` — Apple Developer](https://developer.apple.com/documentation/speech/sfspeechrecognizer)
- **Stealth, AppKit, ScreenCaptureKit, Codesign & LaunchAgents (macOS):**
  - [`LSUIElement` — Apple Developer](https://developer.apple.com/documentation/bundleresources/information-property-list/lsuielement)
  - [`NSWindow.SharingType` — Apple Developer](https://developer.apple.com/documentation/appkit/nswindow/sharingtype)
  - [`NSPanel` — Apple Developer](https://developer.apple.com/documentation/appkit/nspanel)
  - [`ScreenCaptureKit` — Apple Developer](https://developer.apple.com/documentation/screencapturekit)
  - [`Hardened Runtime` — Apple Developer](https://developer.apple.com/documentation/security/hardened-runtime)
  - [`Disable Library Validation Entitlement` — Apple Developer](https://developer.apple.com/documentation/security/disable-library-validation-entitlement)
  - [`ServiceManagement` / `launchd` Jobs — Apple Developer](https://developer.apple.com/documentation/servicemanagement) e [Creating Launch Daemons and Agents (Apple Archive)](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)
- **EventKit (macOS Calendar):**
  - [`EKEventStore` — Apple Developer](https://developer.apple.com/documentation/eventkit/ekeventstore)
  - [`NSCalendarsFullAccessUsageDescription` — Apple Developer](https://developer.apple.com/documentation/bundleresources/information_property_list/nscalendarsfullaccessusagedescription)
- **Windows (WASAPI Process Loopback & `WDA_EXCLUDEFROMCAPTURE`):**
  - [`ActivateAudioInterfaceAsync` — Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/api/mmdeviceapi/nf-mmdeviceapi-activateaudiointerfaceasync)
  - [`AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS` — Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/api/audioclientactivationparams/ns-audioclientactivationparams-audioclient_process_loopback_params)
  - [`SetWindowDisplayAffinity` (`WDA_EXCLUDEFROMCAPTURE`) — Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser.sh-setwindowdisplayaffinity)
- **Linux (PipeWire & systemd user timers):**
  - [PipeWire Documentation](https://docs.pipewire.org/) e crate [`pipewire`](https://docs.rs/pipewire/latest/pipewire/)
  - [`systemd.unit(5)` — freedesktop.org](https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html)
- **Tauri v2 (Capabilities, CSP, Asset Protocol):**
  - [Tauri v2 Capabilities](https://v2.tauri.app/security/capabilities/) e [Core Permissions Reference](https://v2.tauri.app/reference/acl/permission/)
  - [Tauri v2 Content Security Policy (CSP)](https://v2.tauri.app/security/csp/)
  - [Tauri v2 Asset Protocol](https://v2.tauri.app/security/asset-protocol/)

### 7.3 Áudio DSP, IA Local, Voice Studio & Cloud Streaming
- **Pipeline de Áudio & Codecs Rust:** [`rtrb`](https://docs.rs/rtrb), [`rubato`](https://docs.rs/rubato), [`flacenc`](https://docs.rs/flacenc), [`symphonia`](https://docs.rs/symphonia)
- **Inferência Local & Modelos:**
  - [`ort` (ONNX Runtime Rust)](https://docs.rs/ort)
  - [Silero VAD (`snakers4/silero-vad`)](https://github.com/snakers4/silero-vad)
  - [`whisper-rs`](https://docs.rs/whisper-rs/) e [`sherpa-rs`](https://docs.rs/sherpa-rs/)
  - [NVIDIA Parakeet TDT (`nvidia/parakeet-tdt-0.6b-v3`)](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3)
  - [`pyannote/segmentation-3.0`](https://huggingface.co/pyannote/segmentation-3.0)
  - [Kokoro-82M (`hexgrad/Kokoro-82M`)](https://huggingface.co/hexgrad/Kokoro-82M)
  - [Astral `uv` (Sidecar Python isolado)](https://docs.astral.sh/uv/)
- **Provedores de Streaming STT em Nuvem:**
  - [Deepgram API Docs](https://developers.deepgram.com/docs)
  - [OpenAI Realtime API Guide](https://platform.openai.com/docs/guides/realtime)
  - [Gemini Live API Docs](https://ai.google.dev/gemini-api/docs/live)

### 7.4 Armazenamento, Criptografia, Documentos, Calendários & MCP
- **SQLite, FTS5, Vetores & Criptografia:**
  - [SQLite FTS5 (External Content Tables & `unicode61`)](https://sqlite.org/fts5.html)
  - [SQLite Write-Ahead Logging (WAL)](https://sqlite.org/wal.html)
  - [`sqlite-vec` (`asg017/sqlite-vec`)](https://github.com/asg017/sqlite-vec)
  - [`rusqlite`](https://docs.rs/rusqlite/latest/rusqlite/)
  - [SQLCipher API (`PRAGMA key`, `cipher_version`, `cipher_page_size`)](https://www.zetetic.net/sqlcipher/sqlcipher-api/)
  - [Especificação `age` (`c2sp.org/age`)](https://c2sp.org/age), crate [`age`](https://docs.rs/age), [`keyring`](https://docs.rs/keyring) e [`zeroize`](https://docs.rs/zeroize/)
- **Conversor, Templates, Agendador & Transporte:**
  - [`comrak`](https://docs.rs/comrak), [`typst`](https://docs.rs/typst), [`docx-rs`](https://docs.rs/docx-rs), [`minijinja`](https://docs.rs/minijinja), [`serde_yml`](https://docs.rs/serde_yml/)
  - [`croner`](https://docs.rs/croner), [`chrono-tz`](https://docs.rs/chrono-tz/), [`fs2`](https://docs.rs/fs2/)
  - [`reqwest`](https://docs.rs/reqwest/), [`tokio-tungstenite`](https://docs.rs/tokio-tungstenite/), [`russh`](https://docs.rs/russh/)
- **Calendários & OAuth 2.0:**
  - [RFC 7636 — PKCE](https://datatracker.ietf.org/doc/html/rfc7636) e [RFC 8252 — OAuth 2.0 for Native Apps](https://datatracker.ietf.org/doc/html/rfc8252)
  - [RFC 4791 — CalDAV](https://datatracker.ietf.org/doc/html/rfc4791) e [RFC 5545 — iCalendar](https://datatracker.ietf.org/doc/html/rfc5545)
  - [Google Calendar API (`syncToken`)](https://developers.google.com/calendar/api/v3/reference/events/list) e [Microsoft Graph Calendar Delta Query](https://learn.microsoft.com/en-us/graph/api/calendar-list-delta)
  - [`rrule`](https://docs.rs/rrule/latest/rrule/) e [`icalendar`](https://docs.rs/icalendar/latest/icalendar/)
- **MCP & Servidor HTTP Local:**
  - [Model Context Protocol — Transports (Streamable HTTP & stdio)](https://modelcontextprotocol.io/docs/concepts/transports)
  - [`modelcontextprotocol/rust-sdk` (`rmcp`)](https://github.com/modelcontextprotocol/rust-sdk) / [`rmcp` no docs.rs](https://docs.rs/rmcp/) e [`axum`](https://docs.rs/axum/)

