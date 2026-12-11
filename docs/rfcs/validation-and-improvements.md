# Validação das RFCs (01–07) & Guia de Melhorias

- **Data da auditoria:** 2026-12-06
- **Escopo validado:** [`docs/rfcs/01-audio-stealth.md`](01-audio-stealth.md) a [`docs/rfcs/07-master-blueprint.md`](07-master-blueprint.md) e seus `.prompt.md` de origem
- **Referências canônicas verificadas:** [`AGENTS.md`](../../AGENTS.md), [`00-master-architecture-report.md`](../architecture/00-master-architecture-report.md), [`docs/adrs/0001`–`0008`](../adrs/), [`docs/handoff/marcos-0-4.md`](../handoff/marcos-0-4.md), [`.agents/skills/create-rfc/SKILL.md`](../../.agents/skills/create-rfc/SKILL.md), `Cargo.toml`, `config/kage-koe.example.toml`, `Justfile`, `scripts/verify-boundaries.sh`, `native/macos-bridge/` e `crates/*`.

---

## 1. Sumário Executivo & Scorecard

As 7 RFCs formam uma base arquitetural sólida: a fronteira hexagonal (`crates/core/*` vs `crates/modules/*`), a consolidação feita pela RFC 07 e os ADRs `0001`–`0008` eliminaram os conflitos mais graves da primeira geração (split `kage-core` vs `kage`, particionamento SwiftPM, escritor único SQLite, `ResilientRouter` compartilhado e `SecretVault` unificado).

Entretanto, a auditoria identificou **3 categorias de problemas** que precisam de correção antes da execução dos Marcos 1–4:
1. **Bugs técnicos e lacunas de contrato (P0)** nas RFCs e na própria RFC 07 (ex.: `CircuitBreaker` travando em `HalfOpen`, DDL `sessions_fts` quebrado mantido na RFC 07 §3.3, `ON DELETE CASCADE` destruindo eventos deduplicados de calendário, `Package` portátil `.app` ignorando `portable.mode`, triple inválida `arm64-apple-darwin`, G2P GPLv3 implícita no Kokoro, colisão de `escape_typst` em strings).
2. **Desatualização (*drift*) em relação ao código já implementado no Marco 0 (fatias 1–2):** `kage-core-bus`, `kage-core-audio`, `kage-core-storage`, `kage-core-cli` e `native/macos-bridge/Package.swift` evoluíram além do texto das RFCs (ABI v3, `PcmPacket` em banda, `AudioCaptureBackend` síncrona, `MicDeviceSelection`, `FLAC` em vez de `Opus`, `KageMacFFI` em C).
3. **Conformidade parcial com o checklist `create-rfc`:** ausência de diagramas `.excalidraw`, status `Draft` desatualizado após aprovação dos ADRs `0004`–`0008` e omissão de seções de *Rollback/Teardown* e *Feedback de Revisão* separadas em parte das RFCs.

### Matriz de Diagnóstico por RFC

| RFC | Alinhamento Hexagonal / ADRs | Qualidade Técnica & Edge Cases | Drift c/ Código Atual | Ação Recomendada |
| :--- | :--- | :--- | :--- | :--- |
| **[01 — Audio & Stealth](01-audio-stealth.md)** | Bom (ressalva capabilities/Info.plist) | **3 P0** (`rtrb` sem formato em banda, multi-PID WASAPI quebrando SPSC, falta de filtro Bluetooth HFP) | **Alto** (código já usa ABI v3, `PcmPacket`, IOProc HAL p/ mic e `FLAC`) | Sincronizar com Marco 0 (fatias 2–3) e corrigir WASAPI/NSPanel |
| **[02 — STT, Diarization & Router](02-stt-diarization-router.md)** | Bom (1 vazamento `PyannoteDiarization` em `kage-core-stt`) | **3 P0** (`HalfOpen` sem RAII guard, bleed gate sem PCM do mic, `VoiceprintStore` sem score top-K) + **4 P1** | **Médio** (`kage-core-router`/`stt`/`diarization` ainda são stubs) | Corrigir contratos de `CircuitBreaker`, `SttRequest`, `VoiceprintStore` e `AppleSpeechEngine` antes da fatia 4 / Marco 1 |
| **[03 — Voice Studio, Ditado & MCP](03-voice-studio-voicebox.md)** | **2 desvios** (`WorkspacePaths` vs `AppRuntimeDirs`, `keyring` direto vs `SecretVault`, risco GPLv3 `espeak-ng`) | **3 P0** (Meeting-to-Podcast escuta evento errado, sidecar `--port 0`, MCP sem auth default e clone em `_system/`) + **3 P1** | **Baixo** (stubs iniciais) | Endurecer segurança MCP/sidecar, resolver G2P Pure-Rust, streaming mixer e corrida de modificadores no ditado |
| **[04 — Storage, Templates, Converter & Scheduler](04-storage-templates-converter-scheduler.md)** | **3 desvios** (`V001` mistura Core+Módulos, `AppRuntimeDirs` violado, `keyring` direto) | **4 P0** (FTS5 `session_id`, vetores órfãos `vec0`, variáveis MiniJinja contraditórias, `escape_typst_string`) + **2 P1** | **Alto** (`kage-core-storage` já corrigiu FTS5, `paths.rs`, `SessionStore`) | Alinhar à implementação real de `kage-core-storage`, corrigir contratos de templates/conversor e articular com futura RFC 08 |
| **[05 — Calendar Integrations](05-calendar-integrations.md)** | **3 violações** (`rusqlite` direto, `SecretStore` paralelo, Client ID não-BYO) | **4 P0** (`ON DELETE CASCADE` em `calendar_events_cache`, `occurrenceDate`, `syncToken` vs janela, PKCE edge cases) + **3 P1** | **Médio** (decisões Q1/Q2 já aceitas no ADR-0008) | Remover `rusqlite`/`SecretStore`, adicionar `language_hint` em `calendar_collections`, corrigir cascade, dedup e probe de áudio |
| **[06 — Build, Packaging & Security](06-build-packaging-security.md)** | Bom (ressalva caminho `apps/cli` e remoção de checks no `justfile` inline) | **6 P0** (`effective_exe_dir` p/ `.app`, triple `arm64-apple-darwin`, cert duplicado no keychain, swap não-atômico, SQLCipher `kdf_iter`, streaming `.age.part`) | **Médio** (`Justfile` e `verify-boundaries.sh` já estão mais rígidos que a RFC) | Corrigir scripts/triple/portable `.app` antes do Marco 1 e detalhar recuperação `.age.part` + playback WebView antes do Marco 4 |
| **[07 — Master Blueprint](07-master-blueprint.md)** | Canônico (1 dúvida de worker para `pyannote`) | **6 inconsistências internas** (DDL `sessions_fts`, `CommandBus::send`, falta `language_hint`, `ON DELETE CASCADE`, `vec0` órfãos, `kdf_iter`) | **Baixo** (§6.1.1/§6.1.2 registram desvios, mas §2.3/§3.3/§3.5 não foram atualizados) | Aplicar errata direta nas §§2.3, 3.1, 3.3, 3.5 e criar `docs/architecture/diagrams/*.excalidraw` para promover a `Accepted` |

---

## 2. Achados Transversais (Governança, Fronteira Hexagonal & RFC 07)

### 2.1 Inconsistências Internas na Própria RFC 07 (`docs/rfcs/07-master-blueprint.md`)
> **Atualização (2026-12-06):** As inconsistências normativas abaixo (itens 1–7) e a seção de referências web externas foram aplicadas diretamente em [`07-master-blueprint.md`](07-master-blueprint.md). Mantêm-se abaixo para rastreabilidade da auditoria; permanecem pendentes apenas a decisão de isolamento da diarização (item 8), a atualização de `AGENTS.md` (item 9), a futura RFC 08 (item 10) e os diagramas `.excalidraw` (§2.2).

A RFC 07 é a fonte canônica do projeto, mas suas seções normativas (§2 e §3) não tinham sido atualizadas quando as decisões de implementação (§6.1.1 e §6.1.2) e os ADRs `0004`–`0008` foram adicionados:

1. **[P0] DDL de `sessions_fts` quebrado na §3.3 (`07-master-blueprint.md#L754-L782`):**
   - A §3.3 mantém `session_id UNINDEXED` em `sessions_fts` e trigger genérico `AFTER UPDATE ON sessions`. Como a própria §6.1.1 (`#L1352`) e [`0001_sessions_transcripts_fts.sql#L3-L91`](../../crates/core/kage-core-storage/migrations/core_storage/0001_sessions_transcripts_fts.sql#L3-L91) documentam, isso quebra `snippet()` e leituras FTS5 em runtime porque `sessions` usa a coluna `id`.
   - **Correção:** atualizar §3.3 para espelhar `0001_sessions_transcripts_fts.sql` (sem `session_id`, usando `JOIN sessions ON sessions.rowid = sessions_fts.rowid`, e `AFTER UPDATE OF title, notes_md, summary_md, transcript_text, attendees_text, tags_text`).

2. **[P0] `CommandBus::send` desatualizado na §2.3 (`07-master-blueprint.md#L520`):**
   - O código da RFC mostra `Result<(), mpsc::error::SendError<CoreCommand>>`, enquanto §6.1.1 (`#L1353`) e [`kage-core-bus/src/lib.rs#L250-L261`](../../crates/core/kage-core-bus/src/lib.rs#L250-L261) usam `Result<(), CommandBusClosed>` (com `Box<CoreCommand>` por causa de `clippy::result_large_err`).

3. **[P0] `calendar_collections` sem `language_hint` na §3.3 (`07-master-blueprint.md#L990-L1007`):**
   - O [`ADR-0008`](../adrs/0008-hybrid-calendar-integration.md#L16) e a §6.1 (`#L1338`) travam override manual de idioma por calendário em `calendar_collections`, mas a coluna `language_hint TEXT` está ausente do DDL da tabela.

4. **[P0] `ON DELETE CASCADE` perigoso em `calendar_events_cache` (`07-master-blueprint.md#L1012-L1013`):**
   - `primary_source_id` e `collection_id` têm `ON DELETE CASCADE`. Se um evento estiver deduplicado entre Google e EventKit (via `calendar_event_sources_link`) e o usuário desconectar a fonte primária (Google), o cascade apaga o evento inteiro do cache em vez de re-eleger o EventKit como fonte primária.

5. **[P0] Vetores órfãos em `transcript_vec` (`07-master-blueprint.md#L813-L828`):**
   - `transcript_chunks` tem `ON DELETE CASCADE`, mas a virtual table `vec0` (`transcript_vec`) não possui FK nem trigger `AFTER DELETE ON transcript_chunks` para remover `WHERE chunk_id = old.id`. Além disso, `float[384]` é rígido caso o modelo de embedding mude.

6. **[P0] PRAGMA SQLCipher contraditório na §3.1 (`07-master-blueprint.md#L651`):**
   - Especificar `PRAGMA key = "x'<64_hex_chars>'"` junto com `PRAGMA kdf_iter = 256000;` é inválido no SQLCipher (chaves raw hex pulam PBKDF2 e ignoram `kdf_iter`). Também falta verificação explícita de `PRAGMA cipher_version;` na abertura para impedir degradação silenciosa para driver plaintext.

7. **[P1] Conflito de formato de áudio padrão na §3.5 (`07-master-blueprint.md#L1149, L1172` vs `#L1344`):**
   - A §3.5 continua listando `audio.opus[.age]` e `audio.opus.age.part` como padrão, enquanto §6.1.2 (`#L1344`) e [`config/kage-koe.example.toml#L7`](../../config/kage-koe.example.toml#L7) definiram **`audio.flac`** (`audio.wav.part` durante captura).

8. **[P1] Isolamento de memória da diarização no Marco 3 (`07-master-blueprint.md#L1291` vs [`ADR-0006`](../adrs/0006-unified-model-router-and-worker-isolation.md)):**
   - A §2.2 e §5 colocam `pyannote-segmentation-3.0` + `WeSpeaker` ONNX dentro de `kage-core-diarization` (in-process), enquanto `Whisper` e `Parakeet` rodam em `kage-worker-stt`. O `ADR-0006` exige que modelos ML pesados não retenham RAM/VRAM no processo principal da UI. É preciso definir se `kage-core-diarization` também delega para um subprocesso encerrável (ou compartilha um worker de ML) ou justificar formalmente o footprint residente do `ort` para esses dois modelos.

9. **[P1] Variável `APP_DATA_DIR` em [`AGENTS.md`](../../AGENTS.md#L10) vs `KAGE_KOE_DATA_DIR`:**
   - [`AGENTS.md`](../../AGENTS.md) §1 ainda menciona `APP_DATA_DIR`, enquanto RFC 06, RFC 07 (`#L90`) e [`kage-core-cli/src/main.rs#L61`](../../crates/core/kage-core-cli/src/main.rs#L61) adotaram `KAGE_KOE_DATA_DIR`.

10. **[P1] Relação entre `export_jobs` (RFC 04/07) e a futura RFC 08 (Workflows):**
    - A decisão de 2026-12-06 (`07-master-blueprint.md#L1346`) generaliza `kage-mod-scheduler` em um motor genérico de workflows (RFC 08). Convém congelar novas extensões ad-hoc em `export_jobs` até a RFC 08 definir se `workflows` substitui ou encapsula `export_jobs`.

### 2.2 Conformidade com o Checklist [`create-rfc`](../../.agents/skills/create-rfc/SKILL.md)
- **Diagramas Excalidraw inexistentes (P2, bloqueador para `Accepted`):** nenhuma das RFCs 01–07 possui arquivo `.excalidraw` criado no repositório; além disso, RFC 01/04/05/06 citam caminhos em `docs/architecture/` enquanto RFC 03 e RFC 07 (`#L1367`) padronizam `docs/architecture/diagrams/`.
- **Status e ADRs desatualizados nas RFCs 01–06 (P2):** todas seguem como `Draft` e ainda referenciam apenas `ADR-0001..0003` (ou propõem números que já pertencem a outros ADRs, como RFC 03 propondo `ADR-0004` quando `0004` já é *Split de CLIs e SwiftPM*).
- **Rollback, Teardown e Review Feedback (P1/P2):** RFC 01 e RFC 02 resumem Migração/Rollback/Teardown a células de 1 linha na tabela comparativa; RFC 04 omite *Cost* e *Delivery* em suas matrizes comparativas e não separa *Feedback de Revisão* da *Resposta do Autor*; RFC 05 e RFC 06 também deixam revisões pendentes/vazias.

---

## 3. Validação Detalhada e Melhorias por RFC

### 3.1 RFC 01 — Captura de Áudio Dual-Track, VAD & Stealth (`01-audio-stealth.md`)

**Achados Críticos (P0):**
1. **`rtrb::RingBuffer<f32>` sem metadados em banda (`#L348`, `#L684-L712`):** empurrar `f32` soltos e ler `mic_sample_rate_hz: AtomicU64` fora de banda gera condição de corrida na troca de dispositivo/taxa (ex.: 48 kHz ↔ 16 kHz HFP). *(Já corrigido no código em [`ring.rs#L18-L26`](../../crates/core/kage-core-audio/src/ring.rs#L18-L26) com `PcmPacket`, mas a RFC precisa ser atualizada.)*
2. **Multi-PID WASAPI viola invariante SPSC (`#L260` vs `#L348`):** instanciar um `IAudioClient` por PID escrevendo no mesmo `RtRingProducer` causa *data race*. Cada `IAudioClient` deve ter seu próprio anel SPSC drenado/somado no `AudioIngestWorker`, ou um agregador WASAPI em thread única soma antes do push.
3. **Armadilha Bluetooth HFP ausente em `CaptureConfig` (`#L209-L222`, `#L637-L642`):** falta `MicDeviceSelection` (`Auto` evitando mic Bluetooth quando há mic embutido), captura via IOProc HAL sem `AVAudioEngine` e ancoragem do Aggregate Device nos alto-falantes embutidos (desvios reais já implementados e documentados em `07#L1359-L1360`, mas ausentes na RFC 01). Note-se ainda que [`ProcessTapCapture.swift#L77-L80`](../../native/macos-bridge/Sources/KageMacAudio/ProcessTapCapture.swift#L77-L80) assume `Float32` no `audioIOProc` do tap sem verificar `asbd.mFormatFlags` no próprio tap.

**Melhorias e Correções (P1/P2):**
- **[P1] Contradição `NSPanel` vs `Tauri` (`#L405` vs `#L1031` vs `#L1085`):** `#L405` recomenda `tauri-nspanel`/`objc2-app-kit`, mas essas crates não estão nas dependências e `kage_stealth_apply_window_protection(void* ns_window_ptr, ...)` recebe um `NSWindow*` comum (que não vira `.nonactivatingPanel` sem troca de classe ou criação nativa de `NSPanel`). Definir uma única abordagem para o `hud`.
- **[P1] Ownership do ícone camaleão (`#L417-L419` vs `#L1021-L1042` vs `#L1096`):** Swift manipula `NSStatusItem` enquanto Tauri usa `tray-icon` e `KageMacStealth.h` não expõe funções de tray. Deixar o controle de visibilidade da tray exclusivamente em Rust/Tauri.
- **[P1] `TccSilenceWatchdog` truncando ms e abortando mic mutado (`#L238`, `#L778-L784`):** usar precisão em microssegundos (`elapsed_us`, já adotado em `watchdog.rs`) e **nunca** encerrar com erro fatal por zeros em runtime quando o status TCC é `.authorized` (um mute físico no USB não pode perder a gravação).
- **[P1] `Info.plist`, Capabilities e `build.rs` (`#L1099-L1222`):** adicionar `NSSupportsAutomaticTermination = false` e `NSSupportsSuddenTermination = false`; remover permissões WebView `global-shortcut` e `set-content-protected` (mantê-las só no backend Rust); incluir `media-src 'self' asset: https://asset.localhost blob:` na CSP; documentar que `build.rs` usa feature `--features macos-process-tap` (não compila Swift incondicionalmente).
- **[P1] `AudioPipelineHandle` incompleto (`#L752-L757`):** falta método `stop()` assíncrono/síncrono retornando o path final e métricas de encerramento.
- **[P2] Detalhamento Windows/Linux (`#L248-L294`):** adicionar structs/mapeamentos de erro para `WinWasapiBackend` e ciclo de vida PipeWire/WirePlumber quando streams de um PID alvo surgem/encerram no meio da reunião.

---

### 3.2 RFC 02 — STT Híbrido, Diarização & Model Router (`02-stt-diarization-router.md`)

**Achados Críticos (P0):**
1. **`CircuitBreaker::HalfOpen` pode travar para sempre + bug de `Retry-After` (`#L750-L834`):**
   - `try_acquire_slot` seta `half_open_probe_in_flight = true`, mas se a future em voo for cancelada/dropada (`tokio::select!`, timeout, `StopSession`), o flag nunca volta a `false`. Exige um `ProbeGuard` RAII com `Drop`.
   - `record_failure_with_kind` ignora `Retry-After` de HTTP `429` (`#L518`) e aplica `auth_cooldown` (600s) para `402` em vez de `quota_error_cooldown_secs` (1800s).
   - `ResilientRouter` não implementa `execute(...)` nem roteamento de sessões em **streaming** (exigido pela decisão Marco 0/2 em `07#L1345`).
2. **`HybridDiarizer` incompatível com bleed gate e sem alinhamento por palavra (`#L429`, `#L435`, `#L1238-L1245`):**
   - A fórmula de supressão de eco/bleed (`mic_rms / system_rms < 0.25`) é impossível na assinatura de `assign_speakers`, que recebe **apenas** `system_audio_pcm_16khz` (sem `LocalMic` PCM nem compensação de atraso de eco).
   - `TranscriptSegment` não tem timestamps por palavra; a RFC não define como `AcousticTurn`s múltiplos atribuem falantes a um segmento STT mais longo nem como a UI concilia segmentos parciais ao vivo com a diarização em lote posterior.
3. **`VoiceprintStore` incompatível com prior de participantes e histerese (`#L444-L454`, `#L1167-L1181`):**
   - `VoiceprintProfile` omite `email_hint`, `sample_count` e `is_locked` (presentes no SQL `voiceprints`).
   - `match_speaker` retorna só `Option<VoiceprintProfile>` sem score de similaridade. Isso impede aplicar o bônus `+0.04` para `SpeakerHint`/convidados antes de comparar contra `0.78` (auto) / `0.65` (sugestão). Deve retornar top-K candidatos com `score: f32`.

**Melhorias e Correções (P1/P2):**
- **[P0/P1] Vazamento de domínio em `kage-core-stt` (`#L1080`):** remover `LocalWorkerEngine::PyannoteDiarization` de `kage-core-stt` (ou criar enum compartilhado/mover para `kage-core-diarization`).
- **[P1] `SttRequest` sem `start_ms` (`#L986`) e `SttRoutedAdapter` (`#L1058-L1071`):** adicionar `base_offset_ms` para ancorar timestamps relativos de Whisper/Parakeet na timeline da sessão; corrigir `supports_streaming()` herdado como `false` e corrigir `supports_language(None) -> true` (que rotearia sessões sem idioma para modelos *English-only* como `parakeet_tdt_v2`).
- **[P1] `AppleSpeechEngine` (`#L244-L296`):** `checkLocale` retorna `.tccDenied` para `.notDetermined`, pulando Apple Speech antes mesmo de solicitar permissão; definir cancelamento seguro de `Task`/`AsyncSequence` em `kage_speech_session_destroy` (evitar deadlock/UAF) e explicitar `AVFoundation`/`CoreMedia` em `KageMacSpeech` no `Package.swift`; documentar os frames e IDs `msg_type` completos do protocolo IPC de `kage-worker-stt` (`#L338-L340`).
- **[P1] `ModelManager`, `router.toml` e `router_jobs` (`#L568`, `#L847`, `#L1511-L1587`):** adicionar `SileroVad` ao enum do catálogo; suportar `.tar.bz2`/`.tar.gz` (além de `zip`) e esclarecer se `sha256` valida o arquivo baixado ou o extraído; alinhar `RouterJob` com `last_error_kind` e incremento atômico de `attempts` em `claim_due_jobs`; conciliar JSON Schema de `router.toml` (`additionalProperties: false`) com `config/kage-koe.example.toml` (`[router.*]`).
- **[P1] TLS obrigatório (`#L44`):** travar `reqwest` e `tokio-tungstenite` com `rustls-tls` (sem OpenSSL nativo).

---

### 3.3 RFC 03 — Voice Studio (Voicebox), Ditado Global & MCP (`03-voice-studio-voicebox.md`)

**Achados Críticos (P0):**
1. **Conflito `AppRuntimeDirs` + `SecretVault` (`#L159-L171`, `#L210`, `#L316`, `#L403`):** mover `runtimes/voice-studio/`, `logs/` e tokens de runtime para `AppRuntimeDirs` (no modo `Installed`, nunca em `~/Meetings/_system/`), e trocar `keyring` direto pela porta `kage_core_bus::SecretVault`.
2. **Meeting-to-Podcast escuta o evento errado (`#L257`, `#L275-L276`):** escutar `CoreEvent::SessionCompleted` dispara leitura de `summary.md` antes de `kage-mod-summarizer` terminar de gerá-lo. Deve assinar `CoreEvent::ModuleArtifactReady { artifact_kind: "summary.md", .. }` ou `pipeline_jobs`.
3. **`SidecarSupervisor` e segurança de porta (`#L183-L189` vs `config/kage-koe.example.toml#L35`):** Tier B gerenciado deve iniciar sempre com `--port 0` via `.venv/bin/python -m uvicorn` em *process group* (não `uv run`, que intercepta `stdin`/sinais), nunca enviando `KAGE_SIDECAR_TOKEN` para porta fixa `17493` se já estiver ocupada.
4. **Exposição do gateway `kage-mod-mcp` (`#L372`, `#L1035`, `#L1140`):** `LocalApiConfig::default()` define `auth_token: None` (expondo transcrições na porta `17495` a qualquer processo local) e `require_bearer_token` do TOML não existe na struct; `/v1/profiles/clone` permite `audio_path` em qualquer lugar de `root_dir` (incluindo `_system/`); a tool MCP `voice_clone_profile` omite `consent_confirmed`; `/mcp` deve rejeitar `Origin` inválido com `403`.
5. **Licença GPLv3 oculta no `EmbeddedOnnx` Kokoro (`#L149-L153`):** Kokoro-82M requer fonemização (G2P), frequentemente feita via `espeak-ng` (**GPLv3**). Para manter a licença MIT em `EmbeddedOnnx` (zero Python), especificar o G2P/léxico Rust puro (ou licença permitida) explicitamente. *(Também corrigir `#L1062`: `ffmpeg` com `libmp3lame` continua sendo LGPL/GPL.)*

**Melhorias e Correções (P1/P2):**
- **[P1] Mixer multi-track & M4B (`#L542`, `#L558-L568`, `#L827-L832`):**
  - Substituir decodificação integral em `Vec<f32>` (OOM ~5 GB em audiobooks longos) por normalização EBU R128 + mixagem em streaming de 2 passagens.
  - Substituir *Auto-Ripple* por faixa por *Dialogue Group Ripple* com `StoryChapter` ancorado em `segment_id`.
  - Explicitar `KageMacMedia` em `native/macos-bridge` (`ADR-0004` / `RFC 07#L102`), especificar muxer MP4 para `chpl`/`tx3g` sem corromper `stco`/`co64` pós-`AVAssetWriter`, e preferir ID3v2.3 para `CHAP`/`CTOC` MP3.
- **[P1] Ditado Global (`#L293-L305`, `#L989-L1002`):** remover `#[async_trait]` de `TextInsertionAdapter` (métodos síncronos/main-thread), aguardar soltura das teclas modificadoras antes de sintetizar `Cmd+V`, preservar imagens/arquivos no `ClipboardSnapshot` (marcando com `org.nspasteboard.TransientType`), tratar Wayland GNOME/KDE + `Ctrl+Shift+V` em terminais + limitações da tecla `Fn` no `global-hotkey`, e explicitar `persist_to_disk = false` / `PcmConsumer` no modo efêmero.
- **[P1] OpenAI `/v1/audio/speech` & `assetProtocol` (`#L334-L356`, `#L543`):** aceitar `instructions` e `stream_format` no nível raiz (além de `x_kage`), e declarar `assetProtocol` em `tauri.conf.json` para `stories/*/clips/`.
- **[P2] Ergonomia MCP & `StoryProject` (`#L418`, `#L914`):** usar execução assíncrona/`notifications/progress` em `voice_create_story_from_session` (evita timeout de 60s), remover `idle_shutdown_after` de `StoryProject` e adicionar `cover_path`.

---

### 3.4 RFC 04 — Storage, Summarizer, Conversor & Agendador (`04-storage-templates-converter-scheduler.md`)

**Achados Críticos (P0):**
1. **DDLs incompatíveis com SQLite e com o código implementado (`#L578-L829`):**
   - `V001__core_storage_and_modules.sql` mistura Core (`sessions`) com módulos externos (`summaries`, `export_*`), violando [`ADR-0005`](../adrs/0005-unified-sqlite-single-writer-opt-in-encryption.md#L13) e [`migrations.rs`](../../crates/core/kage-core-storage/src/migrations.rs).
   - `sessions_fts` tem o bug `session_id UNINDEXED` e trigger `AFTER UPDATE` sem lista de colunas; faltam `is_encrypted`/`encryption_scheme`; nomes divergem da RFC 07 (`segments_fts` → `transcript_fts`, `transcript_chunks_vec` → `transcript_vec`, `durable_jobs` → `router_jobs` + `pipeline_jobs`); falta trigger `AFTER DELETE` para limpar vetores órfãos no `vec0`.
2. **Conflito `AppRuntimeDirs` e `SecretVault` (`#L174-L178`, `#L399`, `#L505-L538`):** tirar `locks/`, `cache/` e `logs/` de `<WorkspaceRoot>/_system/` (no modo `Installed` vão para `AppRuntimeDirs`), trocar `/tmp/*.log` por `~/Library/Logs/dev.miyake.kagekoe/`, e trocar `keyring` direto por `SecretVault`.
3. **Contrato quebrado no Summarizer (`#L376`, `#L851-L903`, `#L1148-L1184`):**
   - Contradição na mesma RFC: `#L376` usa `{{ notes }}` / `{{ transcript }}`, enquanto `#L871-L874` usa `{{ manual_notes_md }}` / `{{ transcript_text }}`.
   - `SummaryRequest` não recebe `started_at` nem `duration_ms` (exigidos por [`templates/summaries/executive-minutes.md#L12`](../../templates/summaries/executive-minutes.md#L12) e `one-on-one.md#L11`), `TemplateFrontmatter` omite `output_fields`, e o formato de `summary.decisions`/`topics`/`blockers` nos templates reais (`string`) diverge do JSON esperado na RFC (`{ summary, timestamp }`).
4. **Injeção Typst e lacunas no `kage-mod-converter` (`#L422-L456`, `#L1218-L1280`):**
   - `escape_typst_text()` não protege argumentos entre aspas como `#kage_callout(title: "...")` ou `#link("...")`; exige função separada `escape_typst_string()` escapando `"` e `\`.
   - `ConvertRequest` só aceita `markdown_input: String`, sem entrada estruturada de `transcript.json` para SRT/VTT; `IrBlock::Image` remoto (`https://`) precisa de fallback offline determinístico em PDF/DOCX; modo standalone precisa autorizar `input_path.parent()` no sandbox; e [`templates/pdf/executive-clean.typ`](../../templates/pdf/executive-clean.typ) precisa alinhar-se ao marcador `// @kage-body` / `kage_callout`.

**Melhorias e Correções (P1/P2):**
- **[P1] Agendador (`#L485-L508`, `#L1330-L1351`):**
  - Adicionar `#[serde(default)]` nos novos campos de `ExportDestination` e `ScheduledExportJob` para não quebrar o stub.
  - Elegibilidade deve consultar artefatos pendentes por `(session_id, artifact_kind)` contra `export_artifact_hashes` (filtrar por `started_at > last_run_at` perderia sessões cujo resumo/PDF chegou depois via `router_jobs`).
  - Incluir `{HH}-{mm}` ou `{short_id}` no `naming_pattern` default para evitar sobrescrita de reuniões com mesmo slug no mesmo dia.
  - Tratar `export_runs` órfãos em `'running'`, `known_hosts` no SFTP, limite de payload para `Webhook`, reconciliação `[[scheduled_exports]]` TOML vs SQLite e ponte para a futura **RFC 08 (Workflows)**.
- **[P1] Sincronizar com código real de `kage-core-storage`:** atualizar assinaturas de `SessionStore` (`FinalizedSession`, `RecoveryReport` com `skipped_active_parts`), `reindex_orphan` (hoje ainda não lê `notes.md`/`summary.md` em `session_store.rs#L380-L406`) e formato padrão `audio.flac`.
- **[P2] Especificar `redact_secrets_before_cloud` (`#L1184`)** e completar colunas *Cost/Delivery/Migration/Rollback* + *Resposta do Autor* nas matrizes da RFC 04.

---

### 3.5 RFC 05 — Integrações de Calendário (`05-calendar-integrations.md`)

**Achados Críticos (P0):**
1. **3 violações de ADRs já aceitos:**
   - Usa `rusqlite` direto em `kage-mod-calendar` e tabela `calendar_schema_migrations` (`#L897-L902`) — viola [`ADR-0005`](../adrs/0005-unified-sqlite-single-writer-opt-in-encryption.md) (deve injetar `Database` de `kage-core-storage`, registrar em `schema_migrations` com `component = "mod_calendar"`, e usar `calendar_events_cache`).
   - Cria `SecretStore` + `calendar_secrets.enc` paralelos (`#L634-L674`) — viola [`ADR-0005`](../adrs/0005-unified-sqlite-single-writer-opt-in-encryption.md) / [`kage-core-bus`](../../crates/core/kage-core-bus/src/lib.rs#L271) (`SecretVault`).
   - Deixa abertos Client IDs embutidos e inferência de idioma (`#L558`, `#L1143-L1145`) — já resolvidos no [`ADR-0008`](../adrs/0008-hybrid-calendar-integration.md) (BYO Client ID + `language_hint` manual em `calendar_collections`, que ainda falta no modelo e no SQL da RFC).
2. **Deleção em cascata destrutiva (`#L948-L949`, `#L1004-L1012`):** `ON DELETE CASCADE` em `calendar_events.primary_source_id` / `collection_id` apaga o evento deduplicado inteiro mesmo se outra fonte em `calendar_event_sources_link` continuar ativa. Ao desconectar uma fonte, deve-se re-eleger outro vínculo ou limpar só os eventos órfãos.
3. **Falha na deduplicação de recorrências reagendadas (`#L443`, `#L542`):** `EventKitCalendar` não extrai `EKEvent.occurrenceDate`, então ocorrências movidas geram `starts_at` novo em vez do `recurrence_id` original usado por Google/CalDAV. Além disso, `calendar_automation_state` chaveado apenas por `dedup_fingerprint` perde o estado se a chave de fallback 2/3 mudar após edição de título/horário.
4. **Conflito `SyncRequest` vs `syncToken` do Google (`#L300-L305`, `#L561-L569`):** Google `syncToken` sincroniza todo o calendário incrementalmente; misturar com janela (`window_from`/`window_to`) e purgar ausentes da janela `now-30d` no `410 Gone` pode apagar eventos-mestre recorrentes antigos ainda ativos.
5. **Hardening de OAuth PKCE Loopback (`#L549-L579`, `#L706`):** ignorar requests secundários como `/favicon.ico`, escapar HTML de `error_description` (XSS refletido), enviar `Cache-Control: no-store`, adicionar `CancellationToken`, consultar `userinfo`/`id_token` para `account_hint` e persistir `auth_state = 'ReauthRequired'` em `400 invalid_grant`.

**Melhorias e Correções (P1/P2):**
- **[P1] Redirect do iCloud CalDAV (`#L604-L611`):** `caldav.icloud.com` redireciona para shards `p*-caldav.icloud.com`, fazendo `reqwest` remover `Authorization` e disparar imediatamente `401 -> ReauthRequired`. Resolver shard antes ou reenviar Basic Auth apenas para hosts `*.icloud.com` HTTPS validados; suportar Basic Auth no `.ics` (§4.5) e múltiplos `VEVENT`s por `.ics`.
- **[P1] `CallReadinessProbe` com falsos positivos e browsers (`#L422-L437`, `#L759-L775`, `#L885-L887`):** checar `(áudio global ativo OU PID ativo)` dispara auto-start com Spotify + Chrome aberto (pois `Chrome` e `callservicesd` estão sempre ativos). Exigir atividade de áudio **por processo** (`kAudioProcessPropertyIsRunningOutput`/`Input`) ou **microfone ativo**; documentar que fechar aba do Meet não mata o PID do browser (auto-stop depende dos 180s de silêncio); corrigir domínio `zoomgov.com` (não `zoom.gov`), adicionar `meet.google.com/lookup/...` e normalizar `zoommtg://`/`msteams://` antes de filtrar `https://`.
- **[P1] `EventKitBridge` e fronteira `AppKit` (`#L473`, `#L477`, `#L510-L544`):** implementar o debounce de 400 ms e proteção contra UAF em `kage_cal_destroy`; extrair `EKParticipant.isCurrentUser`; mover `NSApp.activate` para `apps/desktop` (`KageMacStealth`), mantendo `KageMacCalendar` livre de `AppKit`.
- **[P1] Alinhar snippet `CoreCommand` (`#L798-L819`)** ao código real de [`kage-core-bus/src/lib.rs#L104-L133`](../../crates/core/kage-core-bus/src/lib.rs#L104-L133).

---

### 3.6 RFC 06 — Build, Empacotamento, Assinatura TCC & Segurança (`06-build-packaging-security.md`)

**Achados Críticos (P0):**
1. **Modo portátil `.app` no macOS nunca ativa (`#L707-L708`, `#L1100-L1106` vs [`paths.rs#L41-L55, L136-L143`](../../crates/core/kage-core-storage/src/paths.rs#L41-L55)):** `package-macos-portable` coloca `portable.mode` e `data/` ao lado de `KageKoe.app`, mas `current_exe().parent()` retorna `KageKoe.app/Contents/MacOS` (3 níveis abaixo). `effective_exe_dir` precisa subir `.app/Contents/MacOS` → pasta pai do `.app` (e tratar App Translocation). Também em `paths.rs#L166`, `is_writable_dir` precisa de probe de escrita real em vez de apenas `!readonly()`.
2. **Target triple inválido `arm64-apple-darwin` no `justfile` (`#L1080-L1105`):** Cargo e Tauri exigem `aarch64-apple-darwin` (enquanto `swift build --arch` usa `arm64`). Além disso, `build-core` e `build-macos` gravam em pastas diferentes (`target/release/` vs `target/<triple>/release/`), e `kage-core-audio/build.rs` recompila Swift no `$OUT_DIR` sem `--arch`.
3. **Keychain duplicado e erro silenciado em `setup-macos-codesign.sh` (`#L178-L253`):** `security find-identity -v` ignora certificados já importados sem `trustRoot`, gerando um segundo `KageKoe Local Dev` e causando ambiguidade no `codesign`; `#L248` usa `|| true` em `set-key-partition-list`, escondendo falhas de senha/permissão.
4. **Riscos em `install-macos.sh` (`#L406-L525`):**
   - `sudo rm -rf "${APP_DST}" && sudo mv ...` não é atômico (mover para `.old.$$` antes do swap).
   - Só encerra processo `"KageKoe"`, deixando `kage-core`, `kage` e `kage-worker-stt` segurando locks SQLite.
   - `find ... -maxdepth 2` pode assinar `.framework` antes dos binários internos; usar assinatura recursiva *deepest-first* (incluindo `libonnxruntime.dylib` e `kage-worker-stt` em `Contents/Helpers/`).
   - `launchctl bootout` é assíncrono; fazer polling antes de `bootstrap`.
5. **CLIs, `__TEXT,__info_plist` e múltiplos `CFBundleIdentifier`s (`#L272-L274`, `#L442-L453`, `#L662-L664`):** faltam os XMLs de `entitlements-cli.plist` (especialmente separados para `kage-core` vs `kage`) e `Info.plist` embutido; além disso, usar 3 `CFBundleIdentifier`s diferentes obriga o usuário a conceder TCC 3 vezes separadamente.
6. **SQLCipher e recuperação de `.age.part` (`#L851-L872`, `#L1257`):**
   - Remover `PRAGMA kdf_iter = 256000` junto de chave raw `x'...'`; exigir `PRAGMA cipher_version;`, `Zeroizing<String>` na string SQL completa do `PRAGMA key`, shutdown do `ReaderPool` + `wal_checkpoint(TRUNCATE)` e rebuild de `sessions_fts`/`transcript_fts`/`transcript_vec` ao migrar (pois `sqlcipher_export` falha com `vec0`).
   - Corrigir estimativa de perda de `age` STREAM (`64 KiB` em Opus 32–48 kbps equivale a **11–16 s** de buffer, não 4 s), especificar recuperação parcial de `.age.part` truncado em `recover_on_startup`, e definir como o player WebView reproduz áudio cifrado (já que `asset:` lê bytes cifrados).

**Melhorias e Correções (P1/P2):**
- **[P1] Alinhar `justfile`, `tauri.conf.json` e CI com RFC 07 & repo atual:**
  - Não substituir [`scripts/verify-boundaries.sh`](../../scripts/verify-boundaries.sh) pelo snippet incompleto da RFC 06 (`#L1054-L1063`, que remove checagens de `rusqlite`, Swift e `otool -L`).
  - Atualizar `tauri.conf.json` com `bundle.externalBin` (`kage-worker-stt`, `kage`, `kage-core`), janela `hud` e `assetProtocol`.
  - Corrigir `apps/cli` (`kage`, em vez de `crates/apps/kage-cli`) e subcomandos `doctor`/`models` de `kage-core`.
  - Corrigir CI (`.github/workflows/ci-release.yml`): passar `--target ${{ matrix.target }}`, adicionar `libayatana-appindicator3-dev`, `librsvg2-dev`, `pkg-config` e `libfuse2` no Linux, e adicionar receitas portáteis de Windows (`.zip`) e Linux (`.tar.gz`).
  - Incluir `--manifest-path apps/desktop/src-tauri/Cargo.toml` no `just check`/`just lint` enquanto `apps/desktop/src-tauri` estiver no `exclude` de [`Cargo.toml`](../../Cargo.toml#L23-L26).
  - Alinhar `[security.encryption]` (`mode = "confidential_only"`, `confidential_tags`) e `audio_format = "flac"` com `config/kage-koe.example.toml`.

---

## 4. Plano de Ação Recomendado (Sem Bloquear o Ritmo dos Marcos)

1. **Imediato (antes da Fatia 4 / Marco 1):**
   - Atualizar [`07-master-blueprint.md`](07-master-blueprint.md) com errata direta nas §§2.3 (`CommandBusClosed`), 3.1 (SQLCipher `PRAGMA`), 3.3 (`sessions_fts`, `language_hint` em `calendar_collections`, `ON DELETE` do cache de calendário, trigger de limpeza de `transcript_vec`), 3.5 (`audio.flac`) e definir a estratégia de memória de `kage-core-diarization`.
   - Atualizar `APP_DATA_DIR` → `KAGE_KOE_DATA_DIR` em [`AGENTS.md`](../../AGENTS.md).
   - Gerar os diagramas editáveis em `docs/architecture/diagrams/*.excalidraw` para concluir a promoção `RFC 07: Draft → Accepted`.
   - Corrigir [`paths.rs`](../../crates/core/kage-core-storage/src/paths.rs#L136-L168) (`effective_exe_dir` para `.app/Contents/MacOS` e write probe em `is_writable_dir`) quando iniciar a empacotação portátil do `.app`.
   - Adicionar um banner no topo das RFCs 01–06 indicando que decisões divergentes são regidas por `RFC 07 + ADRs 0004–0008` (ou atualizar apenas os itens P0 antes do respectivo marco).
2. **Antes do Marco 1:** aplicar correções da RFC 01 (`NSPanel`, `Info.plist`, capabilities, `build.rs` com feature), RFC 02 (`AppleSpeechEngine` `.notDetermined`, IPC `kage-worker-stt`, `SttRequest.start_ms`) e RFC 06 (`aarch64-apple-darwin`, `setup-macos-codesign.sh`, `install-macos.sh`, `entitlements-cli*.plist`, `externalBin`).
3. **Antes do Marco 2:** aplicar correções de `CircuitBreaker` (`ProbeGuard` + `Retry-After`) + streaming routing (RFC 02), templates/conversor/agendador (RFC 04) e escrever a **RFC 08 (Workflows)** unificando `export_jobs`.
4. **Antes dos Marcos 3–4:** aplicar correções de dedup/sync/PKCE/CalDAV/Readiness (RFC 05), `VoiceprintStore` top-K + bleed gate (RFC 02), e segurança MCP/sidecar/G2P Pure-Rust/streaming mixer/recuperação `.age.part` (RFC 03 e RFC 06).

---

## 5. Decisões em Aberto para o Mantenedor

1. **Janela `hud` no macOS:** usar `tauri-nspanel` (Rust/ObjC sobre `WryWindow`) ou criar um `NSPanel` nativo puro em `KageMacStealth` (sem depender de swizzling na WebView do Tauri)?
2. **Diarização offline (`pyannote` + `WeSpeaker`) no Marco 3:** rodar via `ort` dentro de `kage-core-diarization` (consumindo ~200–400 MB residentes quando usado) ou isolar em `kage-worker-stt` / worker dedicado para manter devolução de 100% da RAM (`ADR-0006`)?
3. **G2P Pure-Rust do Kokoro-82M (`EmbeddedOnnx`, Tier A):** qual estratégia adotar para fonemização sem introduzir dependência GPLv3 (`espeak-ng`) — dicionário léxico embarcado (ex.: CMUdict/OpenPhonemizer permissivo + regras PT-BR/EN) ou restringir Tier A ao runtime `sherpa-onnx` com modelo que dispense `espeak-ng`?
4. **Identidade TCC das CLIs no macOS:** manter `CFBundleIdentifier` distintos (`.core` / `.cli`) com múltiplas aprovações TCC ou embutir `kage` / `kage-core` com política unificada dentro de `KageKoe.app/Contents/MacOS/` (ou via `Dev` helper) para reduzir atrito de permissões?
5. **Governança das RFCs 01–06:** após aplicar a errata na RFC 07, prefere manter as RFCs 01–06 congeladas com banner apontando para `RFC 07 + ADRs` como fonte canônica, ou atualizar individualmente os textos de 01–06?
   - *Interino (2026-12-06):* banner de precedência aplicado no topo das RFCs 01–06. É reversível e não impede atualizar os textos depois.

---

## 6. Status de Resolução (atualizado em 2026-12-10)

| Achado | Status | Onde |
| :--- | :--- | :--- |
| §2.1 #1–#7 (RFC 07: `sessions_fts`, `CommandBusClosed`, `language_hint`, `ON DELETE`, `transcript_vec`, SQLCipher, `audio.flac`) | ✅ Errata aplicada pelo mantenedor + agente | `dd95e5a` |
| §2.1 #9 — `APP_DATA_DIR` → `KAGE_KOE_DATA_DIR` | ✅ `AGENTS.md` e relatório mestre | `250a814` |
| RFC 07 §1.1 — dependências observadas de `kage-core-audio`/`-cli`/`-storage` | ✅ Sincronizadas com os `Cargo.toml` reais | `250a814` |
| RFC 01 P0 #1 — `rtrb` sem formato em banda | ✅ No código (`PcmPacket`); RFC 01 sinalizada por banner | `2c0ac9d` |
| RFC 01 P0 #3 — armadilha Bluetooth HFP | ✅ No código (mic HAL + `MicDeviceSelection` + relógio embutido), validado em hardware | `b33a27e`, `bb793cc`, `55d2f1f` |
| RFC 01 P0 #3 (parte) — tap assume `Float32` sem checar o ASBD | ⬜ Pendente: exige teste específico com dispositivo não-Float32 | — |
| RFC 01 / 07 — Silero VAD v5 + `libonnxruntime.dylib` | ✅ Script corrigido (`*.dSYM/*`) e validado em hardware (`live_probe` + teste `--ignored`) | `086be99`, `da22b8b`, `9ed9c75` |
| RFC 02 P1 — `AppleSpeechEngine` `.notDetermined` + `SequentialRecognizer` + `kage-core record`/`search`/`sessions`/`doctor` | ✅ Implementado e validado em hardware (rodadas 9, 10, 10a, 11); `max_segment_ms` de reunião reduzido p/ 10 s (`aa924ce`) e parciais "ao vivo quando livre" implementadas (`571f040`, aguardando hardware) | `8f295bc`, `08a069b`, `2e1aca3`, `8946d31`, `abfee12`, `aa924ce`, `571f040` |
| RFC 02 P0 #1 — `CircuitBreaker` preso em `HalfOpen` + `Retry-After` + cooldown de `402` | ✅ Sonda única RAII, cooldowns por tipo, `from_http_status` | `b4ce32f` |
| RFC 02 P0 #1 (parte) — `ResilientRouter::execute` + roteamento de streaming | ⬜ Pendente (Marco 0 fatia 4 "ao vivo quando livre" / Marco 2) | — |
| RFC 04 P1 — `reindex_orphan` sem `notes.md`/`summary.md` | ✅ Reindexados e pesquisáveis | `4afe27c` |
| RFC 04/07 — formato padrão `audio.flac` (§6.1.2) | ✅ Conversão WAV → FLAC verificada em `finalize`/recuperação; fallback `audio_format = "flac"` | `4afe27c` |
| RFC 06 P0 #1 — modo portátil `.app` nunca ativa + `is_writable_dir` | ✅ `effective_exe_dir` sobe para a pasta do bundle; App Translocation; probe real de escrita | `4afe27c` |
| RFC 06 P0 #2 — triple `arm64-apple-darwin` | ✅ Snippet do `justfile` na RFC 06 corrigido para `aarch64-apple-darwin` | `250a814` |
| §4 item 1 — banner nas RFCs 01–06 | ✅ Aplicado (ver decisão 5) | `250a814` |
| RFC 06 P0 #3/#4 — `setup-macos-codesign.sh` e `install-macos.sh` | ⬜ Pendente: mexe em keychain e `/Applications`, precisa ser executado e validado pelo mantenedor | — |
| §2.2 — diagramas `.excalidraw` | ⬜ Pendente (único bloqueio para a RFC 07 virar `Accepted`) | — |
| §5 — decisões 1–4 | ⬜ Aguardando o mantenedor | — |
