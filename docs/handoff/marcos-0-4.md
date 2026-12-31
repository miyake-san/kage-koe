# Handoff — Roadmap de Implementação (Marcos 0 → 4)

> **Para quem retoma o trabalho (humano ou agente):** este documento é o ponto de partida para continuar a implementação do `kage-koe`. Ele resume o estado atual, as regras que não podem ser quebradas, as armadilhas já descobertas e, para cada marco, o que fazer, onde mexer, qual RFC ler e como provar que terminou.
>
> - **Fonte canônica:** [RFC 07 §5 (Roadmap)](../rfcs/07-master-blueprint.md#5-roadmap-de-implementação-incremental-marcos-0-a-4). Em caso de conflito, a RFC vence; atualize este doc.
> - **Atualizado em:** 2026-12-30 · **Branch:** `main` (`b038219`, merge do PR #6 com todos os lotes 1 a 13)
> - **Estado vivo e por onde começar:** [`MEMORY.md`](../../MEMORY.md). **Quando está pronto / quando parar:** [`definition-of-done.md`](definition-of-done.md). **Tarefas com critérios de aceite:** [`tarefas.md`](tarefas.md). **Vários agentes em paralelo:** [`prompt-paralelo.md`](prompt-paralelo.md).

---

## ▶ Comece aqui (nova sessão)

**Onde estamos (2026-12-11):** Marco 0, fatia 4. Já funcionam **e estão validados em hardware real** (MacBook Pro, macOS 26.6):
- captura dual-track (mic + áudio do sistema via Process Tap), inclusive com fone Bluetooth;
- gravação à prova de crash (`SIGKILL` + `kage-core doctor`: **~100% do áudio recuperado em FLAC**, 8/8 frases preservadas), com duração real da sessão corrigida após `recover_on_startup`;
- VAD por canal (**Silero v5** e energia, com `max_segment_ms = 10 s` em reunião desde `aa924ce`);
- transcrição on-device com Apple Speech em pt-BR (`SequentialRecognizer` **"ao vivo quando livre"**, `14/14` falas reconhecidas ao vivo em `115.2 s`, `0` erros e `0` timeouts);
- `kage-core record` + `status` / `sessions` / `search` / `doctor` sobre sessões reais.

**Validado em 2026-12-11 (rodadas 12–13):**
- **Rodada 12 (`Teste ao vivo`, `115,2 s` FLAC):** Silero v5 + corte de `10 s` (`aa924ce`) + parciais **"ao vivo quando livre"** (`571f040`) com voz + vídeo → **14 de 14 reconhecidas, 14 ao vivo, 0 erros, 0 timeouts** (`13` frases não-vazias salvas). *Nota:* quando o áudio está em inglês com `locale = pt-BR`, o `SFSpeechRecognizer` faz aproximação fonética em português (esperado até o roteamento por idioma / Whisper nos Marcos 1–2).
- **Rodada 13 (`Teste do pkill` + `doctor`, `49,184 s`):** processo morto com `pkill -9` aos `00:49` → `kage-core doctor` reparou `1` `.part`, converteu `audio.wav` → `audio.flac` (`2.360.832` frames @ `48 kHz` = `49,184 s`, ~100% preservado) e fechou a sessão como `recovered` com os `8` segmentos já gravados. *Bug encontrado e corrigido na hora:* `recover_on_startup` lia `last_activity` **depois** de `repair`/`write_metadata`, registrando `duration_ms` até a hora do `doctor` (`00:01:48` em vez de `00:00:49`); corrigido em `recovery.rs`/`session_store.rs` para usar a duração real do áudio recuperado (ou `mtime` pré-reparo).

**Onda 1 concluída (2026-12-11):** as 12 tarefas T01–T12 estão integradas (ver [`tarefas.md`](tarefas.md)). `transcribe` (T01) e `models` (T02) existem e foram validados em hardware, a busca foi medida em 37 µs (T06).

**1º passo (o que falta):** ver o status do DoD em [`definition-of-done.md` §5](definition-of-done.md#5-dod-do-marco-0-status).
1. **Troca de saída em hardware (§4.0):** ✅ validada em 2026-12-24 (sessão `5680cb95`). **O Marco 0 está fechado.**
2. **Onda 2:** todos os lotes 4 a 13 já estão na `main` (PRs #3 `36a0ba0`, #4 `8d66582`, #5 `4c770c2` e **#6 `b038219`**); ver [`tarefas.md`](tarefas.md). O app foi instalado e validado nas etapas 1–3 do [`como-testar.md` §2x](como-testar.md) em 2026-12-30; faltam as etapas 4–5 (e o bleed gate T16, §2n).
3. **Próximo: finalizar o app.** O que existe, o que falta, a ordem dos lotes e as decisões necessárias estão em [`plano-app.md`](plano-app.md). `kage summarize`, o consumidor das filas e o motor de workflows (RFC 08) vêm depois.

> **Blocos para colar no terminal: sem comentários `#`.** O zsh interativo do mantenedor não aceita comentários (`interactivecomments` desligado): `# c) …` deu `parse error near ')'` e a colagem inteira falhou (2026-12-10). Explique fora do bloco.
- **Como o `record` foi montado** (para reaproveitar no `transcribe` e no app do Marco 1):
  - `kage_core_cli::recording` (lib, sem dependência de SO): `start(store, bus, backend, request, Option<Transcription>)` → `ActiveRecording` com `pump()` (finais → `append_segments` → `TranscriptSegmentReady`) e `stop(on_progress)` (backend → ingestão → `finish()` da fila → `finalize_session` → `SessionCompleted`). Falha do STT nunca para o áudio; sem permissão de fala, grava só o áudio. O `Drop` para a captura se o `stop` não for chamado.
  - `src/record.rs` (só `macos-live`): interface de terminal. `tcc::ensure_responsible_or_exit()` roda no `main` antes do runtime tokio, só para comandos que pedem TCC; SIGINT/SIGTERM encerram com limpeza e um 2º Ctrl+C sai na hora.
  - `kage-core-audio`/`-bus`/`-stt`/`-vad` viraram dependências fixas da CLI (Rust puro sem as features), para que o orquestrador seja testado em qualquer SO; `Box<dyn VoiceActivityDetector>` agora implementa a trait.
- **Para o app:** `session_actor` (T44) traduz os comandos do `CommandBus` para o orquestrador. O `record` continua chamando o orquestrador direto.

**Decisões em aberto do mantenedor** (não decida sozinho):
- **Decisão 4 — identidade TCC das CLIs:** hoje o `Info.plist` usa o `CFBundleIdentifier` provisório `dev.miyake.kagekoe.core`.
- **Decisões 1–3 da auditoria** (`validation-and-improvements.md` §5): `hud`, diarização, G2P.
- **Codesign:** a assinatura persistente (`scripts/setup-macos-codesign.sh`, ADR-0003) acabaria com os prompts repetidos a cada rebuild.

**Como trabalhar neste repositório (aprendido nas sessões anteriores):**
- **Comunicação:** responda em português (pt-BR).
- **Comandos:** **um comando por chamada de Bash**. Encadear (`&&`, `;`) e scripts inline que editam arquivos são bloqueados pela política; use a ferramenta de edição.
- **Testes:**
  - antes de cada commit: `cargo fmt --all`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` e `./scripts/verify-boundaries.sh`;
  - com ponte Swift: `cargo clippy -p kage-core-cli --features macos-live --all-targets -- -D warnings`;
  - os avisos `unused dependency` que restam vêm só dos stubs `kage-mod-*`.
- **Probes:** qualquer probe que toque microfone, áudio do sistema ou fala é rodado **pelo mantenedor**; o agente só escreve testes que não abrem prompt (ex.: `tcc_check`, listagem de microfones, status de permissão).
- **Git:** commits locais Conventional, um por fatia. **Push só com aprovação explícita**, e precisa rodar fora do sandbox, que bloqueia o GitHub.
- **Diagnóstico de crash:** leia `~/Library/Logs/DiagnosticReports/<binário>-*.ips` (campos `termination`, `responsibleProc`). O agente **não** consegue ler arquivos de áudio na pasta temporária do mantenedor; peça a saída dos probes.

---

## 0. Como retomar em 5 minutos

> Guia completo de testes (automáticos, em hardware e CLI), com o que conferir em cada um: **[`como-testar.md`](como-testar.md)**.

Automáticos, sem prompt de permissão. Todos devem ficar verdes; o `verify-boundaries` termina em `verify-boundaries: OK`, e o teste de áudio lista os microfones:
```bash
git switch main
cargo test --workspace
./scripts/verify-boundaries.sh
swift build --package-path native/macos-bridge
cargo test -p kage-core-audio --features macos-process-tap
cargo test -p kage-core-stt --features macos-apple-speech
cargo run -p kage-core-cli --example tcc_check
just lint-desktop
just test-desktop
```

Manuais em hardware (disparam TCC; rodam no terminal do mantenedor, não em agente). Argumentos opcionais: microfone `auto|default|<UID>` e idioma `pt-BR`:
```bash
cargo run -p kage-core-audio --features macos-process-tap --example record_probe -- 15
cargo run -p kage-core-cli --features macos-live --example live_probe -- 60
cargo run -p kage-core-cli --features macos-live --example batch_transcribe -- <audio.wav> pt-BR
cargo run -p kage-core-cli --features macos-live --bin kage-core -- record --title "Teste"
```

Leitura mínima, nesta ordem:
1. [AGENTS.md](../../AGENTS.md): o contrato de engenharia (fronteira do Core, stealth, anti-perda).
2. [RFC 07](../rfcs/07-master-blueprint.md) §1.2 (decisões canônicas), §3 (schema SQL), §5 (roadmap) e §6.1/§6.1.1 (decisões aceitas e desvios).
3. Os ADRs [0001](../adrs/0001-rust-tauri-hexagonal-core.md)–[0009](../adrs/0009-competitive-benchmark-and-feature-coverage.md).
4. A RFC específica do marco que você vai atacar (indicada em cada seção abaixo).
5. [`docs/rfcs/validation-and-improvements.md`](../rfcs/validation-and-improvements.md) (auditoria das RFCs 01–07 de 2026-12-06): bugs P0 nas RFCs e drift entre elas e o código. A **§6** é um checklist vivo do que já foi resolvido. Antes da fatia 4, leia em especial a RFC 02: contrato `AppleSpeechEngine` (`.notDetermined` tratado como negado), `SttRequest.base_offset_ms` e `supports_language(None)`. As RFCs 01–06 têm um banner de precedência: em caso de conflito, valem a RFC 07 e os ADRs 0004–0008.

---

## 1. Estado atual

| Marco | Status | Observação |
|---|---|---|
| **0** — Core headless | ✅ **fechado em 2026-12-24** | Último item: troca de saída durante a captura (§4.0), alto-falante ↔ fone, sessão `5680cb95` |
| **1** — App stealth macOS | 🟡 **em aceite final (etapas 1–3 ✅)** | Lotes 10–13 na `main` (PR #6 `b038219`). App instalado com Silero v5 e uso essencial aprovado em 2026-12-30; faltam as etapas 4 (compartilhamento de tela) e 5 (casos raros) em [`como-testar.md` §2x](como-testar.md). Plano: [`plano-app.md`](plano-app.md) |
| **2** — Router + Summarizer + Conversor + Scheduler + `kage` | 🟡 **blocos de base prontos** | Onda 1 integrou: router resiliente (T05), storage v2 + filas (T06), cofre (T11), summarizer (T07), conversor HTML/TXT/SRT/VTT/PDF (T03/T04), scheduler (T08). Onda 2 (lotes 4 e 5) ligou: emissor IR → Typst, DOCX, `kage convert` com PDF isolado, filas em SQLite com fencing, clientes LLM BYOK e resumo persistido. Faltam o consumidor das filas, `kage summarize`, o motor de workflows e os blocos **B1/B2** aprovados na [`ADR-0009`](../adrs/0009-competitive-benchmark-and-feature-coverage.md) |
| **3** — Calendários + Windows/Linux + Diarização | 🟡 **fatia 1 parcial** | T09 trouxe RRULE/fusos/links/dedup/`.ics` local; faltam OAuth, CalDAV, EventKit, cache SQLite, `MeetingAutomationEngine` e o bloco **B3** da [`ADR-0009`](../adrs/0009-competitive-benchmark-and-feature-coverage.md) (`Ask History`, *Speaker Workspace*, `Pending Proposals`, importador) |
| **4** — Voice Studio + Ditado + MCP + Criptografia | ⚪ Não iniciado | Depende dos Marcos 2–3; escopo expandido pelo bloco **B4** da [`ADR-0009`](../adrs/0009-competitive-benchmark-and-feature-coverage.md) |

### Commits já feitos

| Commit | Conteúdo |
|---|---|
| `742c8c6`, `4a2018a` | `SequentialRecognizer` one-shot + orquestrador `recording` (fatia 4); Apple Speech "ao vivo quando livre" (parciais + fila) |
| `30b151c` | Sessão recuperada de crash passa a usar a duração do áudio salvo (não a hora do `doctor`) |
| **Lote 1 (onda 1)** | **T06** `41cc8c9` (storage v2 + filas + busca 37 µs); **T05** `b09dccf` (router resiliente + fila durável); **T01** `74402e0` (`kage-core transcribe`); **T12** `762fbba` (RFC 08 Workflows) |
| **Lote 2 (onda 1)** | **T02** `7589539` (`models`/ModelManager com SHA-256); **T03** `7698236` (conversor HTML/TXT/SRT/VTT); **T07** `c3af296` (summarizer fusão+MiniJinja); **T11** `cf35352` (SecretVault) |
| **Lote 3 (onda 1)** | **T08** `ebae29c` → `d8aa0a7` (scheduler: cron, catch-up, lock, plano incremental, `LocalFolder`); **T09** `0393d28` → `6730118` (calendário: RRULE, fusos, links, dedup, `.ics` local); **T10** `b87b6a8` → `ec695f4` (`SpeechAnalyzer` + fallback legado, ABI do Speech v2; ⏳ hardware); `21d2aa3` (fontes Inter/JetBrains Mono, OFL); **T04** `ede15fa` → `7558884` (motor PDF Typst isolado) e `293a78a` (limites documentados) |
| **Lote 4 (onda 2)** | **T14** `02171ad`+`2141556` → `0e156b9`,`a264fa1` (`SqliteRouterJobQueue`, `SqliteArtifactHashStore`, trait no bus); **T17** `19fffbd`+`b8a6a2d` → `4a57e1e`,`9bff4df` (`kage-worker-stt` e `WhisperWorkerProvider`; ⏳ hardware); **T13** `fbe6e49` → `3130b37` (emissor Typst, DOCX, binário `kage convert`); **T20** `d971857` → `3b31d09` (CI e diagramas; ⏳ primeiro run no GitHub) |
| **Lote 5 (onda 2)** | **T25** `895718c`+`9719b5a` → `02a248e`,`47b8a81` (contrato da `DurableJobQueue` com fencing, `ProviderFailure::Unavailable`); **T24** `860d124`+`6b7bebc` → `7429b0d`,`e726186` (disco antes da análise, pânico do sink isolado); **T16** `f82888e` → `825d7dd` (idioma por canal e bleed gate; ⏳ hardware); **T21** `6baea7e`+`446c5bb` → `09d4f0d`,`c477116` (PDF num worker com timeout e limite de memória; ⏳ CI Linux); **T15** `7dc3931`+`d832799` → `ec6e820`,`8808428` (`kage-mod-llm` e resumo persistido) |
| **Lote 6 (onda 2)** | **6a:** T30 `d4e877b` → `7795dde` (checkout SHA-256 no CI; ⏳ GitHub); T29 `156ca0a`+`6be4fd7` → `c9d9785`,`d4a4ce9` (`TranscriptSegment.language`, storage v4); T27 `c37e2fc` → `96e38b9` (`DocumentIr` estruturado); T19 `37e2f85`+`59733bb` → `db4e9ec`,`3dff339` (logs com redação). **6b:** T26 `9eaff67` → `7981475` (`kage-worker-protocol`); T18 `e3caf64` → `0e4c45b` (`transcribe --session`; ⏳ hardware); T22 `9e26c2f` → `a0aa7e5` (`speech status/install`, ABI do Speech v3; ⏳ hardware). **6c:** T28 `08ac3d2` → `675acd6` (análise num thread próprio); T23 `1413ec1` → `3dcb5e0` (`transcribe --engine whisper`; ⏳ hardware) |
| **Lote 9 (onda 2)** | **T41** `2b7ad26` → `6e5b725` (VAD de energia não aprende fala contínua como ruído); **T42** `cb717e6` → `2e74039` (aviso de zeros no meio da sessão); **T40** `7be7b63`+`ee71489` → `a48a83b`,`93d1728` (mic segue a entrada padrão). Hardware ✅ 2026-12-28 (T41 só em áudio gravado) |
| **Lote 10 (onda 2)** | **T43** `805002e`,`5febf05` (assinatura e instalação; ⏳ execução do mantenedor); **T46** `b7ffc97` (`config.toml`); **T45** `e3ff19a`,`9ffdcde` (detalhe da sessão e marcadores) e a correção da recuperação `bf3e426`,`afc506d`; **T44** `7098781`,`c181900`,`7a5bbe3` (ator de sessão; ⏳ hardware com o app) |
| **Lote 11 (onda 2)** | **T52** `34e4f4a`,`4c172c0` (trava de sessão em uso); **T48** `e582e0c` (`KageMacStealth`); **T47** `823c65b`,`e7bd8b5`,`e260e46` (casca Tauri). T47 e T48 ⏳ hardware no aceite da T51 |
| **Lote 12 (onda 2)** | **T50** `384af2e`,`7f95f43` (legenda ao vivo no HUD); **T49** `c88f9e5`,`ac58307`,`755f448` (janela principal). As duas ⏳ hardware no aceite da T51 |
| **Lote 13 (onda 2)** | **T51** `f53dc5f`,`4f7774e`,`abed4b2`,`6d5f2d2`,`72ae2c9` (`KageKoe.app` completo). ⏳ instalação e aceite do mantenedor, §2x |
| `0684a8f` | RFCs 01–07, as 4 decisões aceitas, os desvios, ADRs 0004–0008 e a config de exemplo |
| `232df7c` | Fatia 1: `kage-core-bus`, `kage-core-storage` e CLI `kage-core` (`status`/`doctor`/`sessions`/`search`), mais `verify-boundaries` |
| `d178f57` | Fatia 2: SwiftPM dividido em 5 alvos, Process Tap em `KageMacAudio` e feature `macos-process-tap` |
| `72ab189` | Probe manual `crates/core/kage-core-audio/examples/tap_probe.rs` |
| `d308d34` | Este handoff + validação do Process Tap em hardware; limpeza de avisos do manifesto |
| `2c0ac9d` | Fatia 3a: anel SPSC (`PcmPacket`), `AudioIngestWorker`, watchdog TCC, gravador `audio.wav.part`, DSP (reamostragem/alinhamento), backend mock, wrapper `MacProcessTapBackend`, `record_probe` |
| `7085c41` | Auto-recuperação: watchdog de vida dos streams (ABI v2), lacunas preenchidas pelo relógio do host, medidor por segundo no probe |
| `3f7eaf2` | Decisões de 2026-12-06 (RFC 07 §6.1.2): FLAC, STT ao vivo com 4 provedores, motor de workflows (RFC 08) |
| `b33a27e` | Seleção explícita do microfone (`MicDeviceSelection`, ABI v3) e listagem de dispositivos sem TCC |
| `bb793cc` | Mic via IOProc HAL (sem `AVAudioEngine`) e aggregate ancorado nos alto-falantes embutidos |
| `55d2f1f` | Modo `auto` também evita microfones virtuais (Perssua, BlackHole, Loopback) |
| `18b3d83` | Handoff: histórico da validação em hardware |
| `dd95e5a` | Errata da RFC 07 e auditoria das RFCs 01–07 (`validation-and-improvements.md`), feitas pelo mantenedor |
| `4afe27c` | WAV → FLAC verificado na finalização/recuperação; `notes.md`/`summary.md` reindexados; `effective_exe_dir` ciente de `.app`; probe real de escrita |
| `b4ce32f` | `CircuitBreaker` com sonda única RAII, `Retry-After` e cooldowns de credencial/cota |
| *(docs)* | `KAGE_KOE_DATA_DIR` no `AGENTS.md`, banner de precedência nas RFCs 01–06, triple `aarch64` na RFC 06, status de resolução na auditoria |
| `0692cf1`, `be607d8` | Guia `como-testar.md`; `record_probe` com FLAC; codecs otimizados em debug; utilitário `flac_convert` |
| `086be99` | VAD: `SpeechSegmenter`, `EnergyVad`, Silero v5 (feature `silero`), `scripts/fetch-vad-assets.sh` |
| `42a6c72` | Eventos de fala no segmentador + `StreamingSttSession`/`LiveTranscriber` (uma tarefa por fala) |
| `8f295bc` | Ponte `KageMacSpeech` (Apple Speech on-device), `AppleSpeechSession`, `Info.plist` embutido na CLI, `live_probe` |
| `a93d201` | Handoff e guia de testes da transcrição ao vivo e do Silero |
| `08a069b` | O probe vira o próprio processo responsável no TCC (`kage_core_cli::tcc`, *disclaim*), mais o exemplo `tcc_check` |
| `e431e5c` | `live_probe` mostra o nível máximo de cada canal |
| `2e1aca3` | `SequentialRecognizer` (uma fala por vez), módulo `kage_core_cli::live`, `live_probe` sobre a fila, exemplo `batch_transcribe` |
| `8946d31` | `kage-core record`: orquestrador `kage_core_cli::recording` (testado com mock), subcomando com Ctrl+C/`--duration`/`--json`, `SttStreamEvent::is_error`, `Box<dyn VoiceActivityDetector>` |
| `9814754`, `58405b8` | Registro do hash do `record` e seção "Comece aqui" no handoff |
| `0f4cab8` | Validação da fila sequencial em hardware (rodada 9) |
| `66ab282` | Blocos de comando sem `#` no handoff (compatível com zsh interativo) |
| `da22b8b` | Correção em `scripts/fetch-vad-assets.sh`: baixar a `libonnxruntime.dylib` real ignorando `*.dSYM/*` |
| `abfee12` | `kage-core search`: juntar snippet FTS5 numa única linha; `status`/`sessions`/`search`/`doctor` validados em sessões reais |
| `9ed9c75` | Silero v5 validado em hardware (rodada 11) + requisito de baixa latência ao vivo |
| `aa924ce` | `VadConfig::meeting_default().max_segment_ms` reduzido de 25 s para 10 s (decisão de 2026-12-10) + atualização da RFC 07 §1.2.3/§6.1.1 |
| `571f040` | "Ao vivo quando livre": `SequentialRecognizer::{begin,push,end}`, legendas parciais em `live_probe` e `kage-core record`, retry automático se falhar ao vivo |
| `31a75b0` | Sincronização de documentação (`marcos-0-4`, `RFC 07`, `validation-and-improvements`) |
| `30b151c` | `recover_on_startup`: a sessão recuperada de crash usa a duração do áudio reparado (não a hora do `doctor`); rodadas 12–13 |

### Histórico da validação em hardware (MacBook Pro, macOS 26.6, Sony WH-1000XM5)

Leia antes de mexer na captura: cada rodada revelou um problema que nenhum teste automatizado pegaria.

| Rodada | Sintoma observado | Causa raiz | Correção |
|---|---|---|---|
| 1 · `tap_probe` (dispositivos embutidos) | ✅ 5 s nos dois canais | — | — |
| 2 · `record_probe` (fone conectado) | Mic com 0 frames; o sistema para em ~2,6 s; volta só ao trocar a saída | O mic padrão era o do fone: abri-lo força o **HFP**, a saída do fone se reconfigura por ~2–3 s e derruba o aggregate (relógio = saída do fone) e o `AVAudioEngine` | `7085c41` (watchdog + preenchimento de lacunas; paliativo) → `b33a27e` (escolha explícita do mic) |
| 3 · mic do MacBook escolhido | Ainda 0 frames; ~7 reinícios/s; sistema com 7–16 mil frames/s e "quebra" ao trocar a saída | O `AVAudioEngine` abre o mic padrão (HFP) ao acessar `inputNode`, e reiniciar na notificação de configuração gerou um loop. O aggregate a 16 kHz em HFP era rotulado como 48 kHz | `bb793cc`: mic via IOProc HAL; aggregate ancorado nos alto-falantes embutidos; taxa lida do aggregate |
| 4 · todas as seleções | ✅ **"Agora foi"**: voz no canal esquerdo, sistema no direito, troca de saída sem quebra | — | `55d2f1f` (política para virtuais) |
| 5 · `record_probe` 30 s + FLAC (2026-12-07, sem fone) | ✅ ~49,6 mil frames/s estáveis nos dois canais, 0 descartes, 0 lacunas; FLAC verificado com 42% do tamanho | Conversão lenta em debug (8,3 s para 31 s) | `opt-level = 3` para os codecs no perfil dev (0,48 s); release: 0,14 s |
| 6 · `live_probe` (1ª vez) | `zsh: abort` ao pedir a permissão de fala | O TCC usou o Info.plist do processo responsável (`Orca Agents`), que não declara Reconhecimento de Fala | `08a069b`: relançamento com *disclaim*; o `Info.plist` embutido passa a valer |
| 7 · `live_probe` 60 s, só voz | ✅ 11 de 11 frases pt-BR corretas, com parciais ao vivo | — | — |
| 8 · `live_probe` 60 s, voz + YouTube, sem fone | ✗ VAD com 12 + 8 falas, só 9 frases; `erro 301: Recognition request was canceled` | O SFSpeechRecognizer on-device cancela uma tarefa quando outra abre no mesmo processo | `2e1aca3`: `SequentialRecognizer` (uma fala por vez) + `batch_transcribe` |
| 9 · `live_probe` 60 s, voz + vídeo (2026-12-10) | ✅ **5 de 5 reconhecidas**, 0 sem resultado no prazo, 0 erros; VAD com 3 + 2 falas; frases `Remoto:` com a fala do vídeo; níveis -17/-10 dBFS. 4 frases impressas (uma fala do mic voltou com texto vazio, descartada) | — | Fila sequencial validada. Observação: fala contínua do vídeo vira poucas falas longas (até 25 s, `max_segment_ms`) |
| 10 · `kage-core record` 45 s, voz + vídeo (2026-12-10) | ✅ Sessão salva com `audio.flac` (44,6 s), `transcript.txt`, 2 de 2 reconhecidas, 0 erros. ⚠ aviso de 2 s de silêncio no sistema no início (nada tocava ainda); texto do vídeo chegou como **uma** frase longa no fim (~25 s de fala contínua) | Silêncio: o Process Tap entrega zeros quando nada toca, indistinguível de TCC bloqueado. Latência: o segmento só fecha no `max_segment_ms` | Esperado. ✅ **Resolvido em `aa924ce`:** `max_segment_ms` de reunião reduzido de 25 s para **10 s** (próxima etapa: streaming parcial "ao vivo quando livre") |
| 10a · `status`/`sessions`/`search`/`doctor` sobre 2 sessões reais (2026-12-10) | ✅ 2 sessões `completed` (9 segmentos); `search vamos` e `search voce` (sem acento) acham a frase com o instante; `doctor` sem nada a reparar. O trecho da busca atravessava linhas da transcrição e quebrava a indentação | O `snippet()` do FTS5 inclui as quebras de linha do texto | A CLI junta o trecho numa linha |
| 10b · Silero via `fetch-vad-assets.sh` | ✗ `dlopen failed` | O `.tgz` da ONNX Runtime traz `lib/libonnxruntime.1.20.1.dylib` **e** `…dylib.dSYM/Contents/Resources/DWARF/libonnxruntime.1.20.1.dylib` (mesmo nome); o `find` pegou o dSYM (`file`: "dSYM companion file") | Script ignora `*.dSYM/*`, confere com `file` e rebaixa (apagando o `.sha256` errado) quando encontra o dSYM |
| 11 · `live_probe` 60 s com **Silero v5** (2026-12-10) | ✅ script se corrigiu sozinho (rebaixou a dylib); `VAD: Silero v5`; 6 de 6 reconhecidas, 0 erros, nenhuma fala vazia; teste `--ignored` do Silero verde. ⚠ O mantenedor pediu, falando na gravação: **"preciso dessa transcrição rápida… para responder as perguntas do recrutador"**. A fala remota contínua chegou num bloco só (~25 s) | Sem parciais (fila sequencial) + `max_segment_ms` de 25 s | `aa924ce` (corte 10 s) + `571f040` ("ao vivo quando livre") |
| 12 · `kage-core record` com Silero v5 + `10 s` + parciais (2026-12-11) | ✅ `115,2 s` FLAC; `Você 10 · Remoto 4` = **14 de 14 reconhecidas (14 ao vivo)**, `13` frases salvas, 0 erros, 0 timeouts; corte de `10 s` ativo. ⚠ Áudio remoto em inglês com `locale = pt-BR` gerou aproximação fonética em português | `SFSpeechRecognizer` usa um único idioma fixo (`pt-BR`) | Esperado no Marco 0 (roteamento por idioma / Whisper nos Marcos 1–2) |
| 13 · `kage-core record` + `pkill -9` + `doctor` (2026-12-11) | ✅ Morto aos `00:49`; `doctor` reparou `1` `.part` → `audio.flac` (`49,184 s`, `2.360.832` frames @ `48 kHz`, ~100% preservado) e fechou como `recovered` com 8 frases. ⚠ `sessions` mostrou `00:01:48` (`108.574 ms`) | `recover_on_startup` chamava `last_activity` **depois** de `repair`/`write_metadata`, pegando o horário do `doctor` em vez do crash | Corrigido em `recovery.rs` + `session_store.rs` (usa duração real do áudio recuperado ou `mtime` pré-reparo) |

### O que já existe e pode ser reutilizado

| Componente | Onde | Pronto para |
|---|---|---|
| Contrato de eventos/comandos | `crates/core/kage-core-bus/src/lib.rs` | `CoreCommand`, `CommandBus`, `CoreEvent` (12 variantes), porta `SecretVault`, `RedactedSecret` |
| Caminhos do workspace | `kage-core-storage/src/paths.rs` | `WorkspacePaths::resolve`, `AppRuntimeDirs`, `OsBaseDirs`, `effective_exe_dir` (AppImage) |
| Escrita atômica | `kage-core-storage/src/atomic.rs` | `atomic_write_bytes` (retorna SHA-256), `sha256_file` |
| Banco SQLite | `kage-core-storage/src/db.rs` | `Database::write` (ator escritor único), `Database::read` (pool), `apply_migrations(component, …)` |
| Sessões + busca | `kage-core-storage/src/session_store.rs` | `SessionStore` (create/append/finalize/notes/search/list) e `recover_on_startup` |
| Reparo de áudio | `kage-core-storage/src/recovery.rs` | `repair_wav_in_place`, `repair_ogg_in_place` |
| Ponte de áudio macOS | `native/macos-bridge/Sources/KageMacAudio/` + `include/kage_mac_audio.h` | Process Tap + mic HAL via C-ABI (**ABI v3**); bindings em `kage-core-audio/src/macos_ffi.rs` |
| Escolha do microfone | `KageMacAudio/InputDevices.swift`, `kage_core_audio::MicDeviceSelection` | `auto` / `default` / UID; `macos_ffi::list_input_devices()` (sem TCC) |
| Backend de captura macOS | `kage-core-audio/src/macos.rs` | `MacProcessTapBackend: AudioCaptureBackend`, com eventos `BackendEvent` (troca de saída, mic em uso, stream reiniciado) |
| Pipeline de ingestão | `kage-core-audio/src/{ring,ingest,dsp,recorder,watchdog}.rs` | `pcm_ring`, `AudioIngestWorker` (disco primeiro + `AnalysisSink` 16 kHz por canal), `WavPartRecorder`, `TccSilenceWatchdog` |
| Testes sem hardware | `kage-core-audio/src/mock.rs` | `MockAudioBackend` (seno/silêncio) para CI e testes end-to-end |
| WAV → FLAC | `kage-core-storage/src/audio_codec.rs` | `convert_wav_to_flac` (streaming, memória constante), `verify_flac_matches_wav` (amostra a amostra), `read_wav_format`/`read_flac_format`. Chamado por `finalize_session`; `FinalAudioFormat::{Flac,Wav}` |
| Circuit breaker | `kage-core-router/src/lib.rs` | `CircuitBreaker::try_acquire() -> Permit` (sonda única RAII), `ProviderFailure::from_http_status`, `parse_retry_after`. **Base do failover do STT ao vivo** |
| VAD | `kage-core-vad` | `SpeechSegmenter::{push, push_events, flush}`, `EnergyVad`, `SileroOnnxVad` + `init_runtime` (feature `silero`), `VadConfig::{meeting_default, dictation_default}` |
| STT | `kage-core-stt` | `SequentialRecognizer` (**use esta com Apple Speech**), `StreamingSttSession`, `SttStreamEvent::to_segment`, `LiveTranscriber` (para provedores que aceitam paralelismo); `apple::AppleSpeechSession` + `authorization_status`/`request_authorization`/`check_locale` (feature `macos-apple-speech`); **backend `SpeechAnalyzer` (macOS 26) ou legado**: `AppleSpeechBackend::{Auto, Analyzer, Legacy}`, env `KAGE_APPLE_SPEECH_BACKEND`, `install_locale_assets` (download só explícito), ABI do Speech **v2** (T10, ⏳ hardware) |
| Conversor PDF | `kage-mod-converter/src/pdf/` | `render_pdf`, `render_pdf_with_files`, `KageTypstWorld` (FS virtual em memória, sem rede), `compose`, `EXECUTIVE_CLEAN_TEMPLATE`. Fontes embutidas em `fonts/`. **Rode em worker com timeout** (limites do Typst na RFC 07 §6.1.1) |
| Scheduler | `kage-mod-scheduler/src/` | `cron` (croner + chrono-tz), `catchup` (coalescido), `lock` (fs2), `plan` + `ArtifactHashStore` (trait agora em `kage-core-bus`; em memória aqui, em SQLite no storage), `destination` (`LocalFolder` atômico), `naming` (`{date}_{title}` sanitizado). Sem loop nem SQLite ainda |
| Calendário | `kage-mod-calendar/src/` | `recurrence` (RRULE/RDATE/EXDATE/RECURRENCE-ID), `timezone` (Windows → IANA), `links`, `dedup`, `ical::ICalFeedProvider` (`.ics` local) |
| Emissor PDF/DOCX e CLI `kage` | `kage-mod-converter/src/{typst_emit,docx}.rs` e `apps/cli` | `RustDocumentConverter` agora gera `PdfTypst` e `Docx`; texto do usuário só entra escapado (revisor: sem fuga). `kage convert <entrada> --to pdf\|docx\|html\|txt\|srt\|vtt` (T13). Ponto de montagem dos próximos subcomandos: `apps/cli/src/main.rs` (enum `Command`). **Ainda sem timeout/limite de memória: T21** |
| Filas e hashes em SQLite | `kage-core-storage/src/{router_jobs,artifact_hashes}.rs` | `SqliteRouterJobQueue` (`DurableJobQueue`, claim atômico, lease) e `SqliteArtifactHashStore` (`ArtifactHashStore`, trait em `kage-core-bus/src/artifact_store.rs`); migração v3. `write_blocking` para portas síncronas (T14). **Ainda sem laço consumidor** |
| Worker de STT | `crates/core/kage-worker-stt` e `kage-core-stt/src/whisper_worker.rs` | Protocolo binário stdin/stdout, `idle_shutdown`, `WhisperWorkerProvider: SttProvider`. Catálogo com `whisper-large-v3-turbo-q5_0` e `whisper-tiny` (SHA-256 oficial). Motor real atrás da feature `whisper` (precisa de `cmake`; **⏳ hardware**). A CLI ainda não o usa (T23) |
| CI e diagramas | `.github/workflows/ci.yml` e `docs/architecture/diagrams/` | Jobs `linux` e `macos`; 3 diagramas Mermaid conferidos contra o código (T20, ⏳ primeiro run no GitHub) |
| Anti-perda na ingestão | `kage-core-audio/src/ingest.rs` | Cada bloco vai ao `.wav.part` antes da análise; pânico do `AnalysisSink` isolado (`catch_unwind`, evento `AudioAnalysisDisabled`, `IngestReport.analysis_disabled`); flush/fsync também com as trilhas paradas (T24) |
| Contrato da fila durável | `kage-core-router/src/queue.rs`, `kage-core-storage/src/router_jobs.rs` | `claim_due_jobs(now_ms, lease_until_ms)`, fencing por `&JobLease` (`LeaseLost`), teto único de 12 tentativas, `ProviderFailure::Unavailable` com failover imediato (T25) |
| PDF isolado | `kage-mod-converter/src/pdf/{isolated,worker,protocol}.rs`, `kage __pdf-worker` | Um processo por documento, timeout 30 s, limite 1 GiB (RSS no macOS, `RLIMIT_AS` no Linux); usado por padrão no `kage convert --to pdf` (T21, ⏳ CI Linux) |
| Bleed gate e idioma por canal | `kage-core-cli/src/bleed.rs`, `record`/`transcribe` | `--lang-remote`, `--no-bleed-gate`, `--bleed-ratio` (padrão 0,25) (T16, ⏳ hardware) |
| Idioma por segmento | `kage-core-bus` (`TranscriptSegment.language`), migração `core_storage` v4 | `record` e `transcribe` gravam o locale do canal em cada segmento (T29) |
| Retranscrição e Whisper na CLI | `kage-core-cli/src/{transcribe,transcription}.rs`, `SessionStore::replace_transcript` | `transcribe --session <id>` com troca atômica e `transcript.prev.json` (T18); `transcribe --engine whisper` via `kage-worker-stt` (T23) |
| Apple Speech: comandos e robustez | `kage-core speech status\|install`, ponte Swift (ABI v3) | Backend visível, fala vazia vira final vazio, teardown do analyzer em falha (T22) |
| Análise fora do thread de gravação | `kage-core-audio/src/ingest.rs` | Fila limitada de 5 s por trilha; descarta análise, nunca áudio (T28) |
| Logs estruturados | `kage-core-cli/src/logging.rs` | JSON por linha com redação de segredos, rotação diária (T19) |
| Protocolo do worker | `crates/core/kage-worker-protocol` | Quadros e tipos do IPC de STT; o `kage-core-stt` não depende mais do worker (T26) |
| Clientes LLM BYOK e resumo persistido | `crates/modules/kage-mod-llm`, `kage-mod-summarizer/src/{routed,persist}.rs` | Anthropic, OpenAI, Gemini e Ollama sobre o `ResilientRouter`; chave do cofre a cada chamada, só por `https` fora do loopback; `summarize_and_persist` grava via `update_summary` (T15) |
| Orquestrador de sessão | `kage-core-cli/src/recording.rs` | `recording::{start, ActiveRecording::{pump, stop}, channels_for}`: cria a sessão, grava (disco primeiro), transcreve opcionalmente e finaliza. Independente de SO; base do `record` e do app do Marco 1 |
| Peças da CLI | `kage-core-cli/src/{tcc,live}.rs` | `tcc::ensure_responsible_or_exit` (sempre no início do `main` de binários que pedem TCC); `live::{make_vad, ensure_speech_ready, apple_sequential, format_line, write_transcript}` (feature `macos-live`) |
| Exemplos de orquestração | `kage-core-cli/examples/{live_probe,batch_transcribe}.rs` | Ao vivo: captura → ingestão → `AnalysisSink` com segmentador por canal → fila. Lote: WAV → canais → 16 kHz → VAD → fila. **Pontos de partida do `kage-core record` e do `transcribe`** |

---

## 2. Regras invioláveis (verificadas ou a verificar)

1. **Fronteira do Core:** nada em `crates/core/*` depende de `kage-mod-*`, Tauri, typst/docx-rs/comrak/minijinja, axum/rmcp, AppKit ou EventKit. `./scripts/verify-boundaries.sh` verifica isso. **Ao adicionar um crate proibido novo, estenda o regex `FORBIDDEN_IN_CORE` do script.**
2. **SQLite único:** só `kage-core-storage` depende de `rusqlite`. Módulos externos recebem o `Database` injetado e registram migrações próprias com `component = "mod_<nome>"`. Nunca edite uma migração publicada; crie a próxima versão.
3. **Filesystem-first:** a pasta da sessão é a fonte da verdade, gravada antes do índice; o índice deve ser sempre reconstruível com `kage-core doctor`.
4. **Anti-perda:** o áudio bruto vai para o disco (`.part`) **antes** de qualquer STT ou API.
5. **Tempo real:** nada de alocação, lock, I/O ou ARC nos callbacks de áudio. Use SPSC `rtrb` e atômicos.
6. **Isolamento de memória:** modelos pesados rodam em worker ou sidecar encerrável, nunca no processo principal (ADR-0006).
7. **Segredos:** nunca em `config.toml`, SQLite, logs ou git; só via `SecretVault`. Não commitar gravações, modelos, `.key`/`.p12`.
8. **Scripts:** `set -euo pipefail` e idempotentes.
9. **Commits:** Conventional Commits, um commit por fatia, com `cargo fmt`, `cargo test --workspace`, `clippy -D warnings` e `verify-boundaries` verdes antes.

---

## 3. Armadilhas já descobertas (leia antes de codar)

| Armadilha | Detalhe | Onde está documentado |
|---|---|---|
| **FTS5 de conteúdo externo** | As colunas da tabela FTS precisam ter o **mesmo nome** das colunas da tabela de conteúdo. O DDL original da RFC tinha `session_id` em `sessions_fts`, mas `sessions` usa `id`. Vale também para `transcript_chunks`/`transcript_vec` no Marco 3. | RFC 07 §6.1.1 |
| **Mic de fone Bluetooth (HFP)** | Abrir o microfone de um fone Bluetooth (WH-1000XM5, AirPods) força o perfil **HFP**: a saída cai de A2DP para 16 kHz "modo chamada" e o dispositivo se reconfigura por ~2–3 s. Isso para o IOProc do Aggregate Device (ancorado na saída) e o `AVAudioEngine`. Sintoma real (2026-12-06): mic com 0 frames e o sistema parando em ~2,6 s. **Correção original:** `MicDeviceSelection::Auto` usa o mic embutido quando o padrão do sistema é Bluetooth. **Desde a T40 (2026-12-24) o padrão é `default`**, que segue a entrada do sistema, headset incluído: tolera 5 s de reconfiguração, limita os reinícios e cai em outro mic com aviso. | RFC 07 §6.1.1, RFC 01 §3.1.2 |
| **Não use `AVAudioEngine` para o mic** | Só acessar `engine.inputNode` já abre o mic **padrão** (o HFP do fone) antes de qualquer troca de dispositivo. Além disso, cada engine novo dispara `AVAudioEngineConfigurationChange`; reiniciar nessa notificação gerou um loop de ~7 reinícios/s e 0 frames. O mic agora é um IOProc HAL direto no dispositivo escolhido, o mesmo caminho do tap. | `b33a27e` → correção seguinte |
| **Relógio do Aggregate Device** | Ancorar o aggregate na saída **padrão** faz a taxa cair para 16 kHz quando o fone entra em HFP (o áudio era rotulado como 48 kHz) e força uma reconstrução, com quebra audível, a cada troca de saída. O aggregate agora é ancorado nos **alto-falantes embutidos** (relógio estável), a taxa é lida do próprio aggregate e o watchdog reconstrói quando a taxa muda. | idem |
| **TCC não roda em agente** | Executar captura de áudio, Speech, Calendar ou Accessibility dispara prompts na tela do usuário. Agentes devem escrever testes que **não toquem o hardware** e deixar um probe manual (veja `tap_probe.rs`). | — |
| **Apple Speech não aceita tarefas paralelas** | O `SFSpeechRecognizer` on-device cancela a tarefa em andamento (`erro 301: Recognition request was canceled`) quando outra é aberta no mesmo processo, mesmo em instâncias e canais diferentes. Rodada 8: 20 falas detectadas, só 9 frases. **Use `SequentialRecognizer`** (uma tarefa por vez; ao vivo com `begin`/`push`/`end`, em lote com `submit`); não rode dois `LiveTranscriber` com Apple Speech ao mesmo tempo. Callbacks: o `recognizer.queue` padrão é a main queue, que não roda numa CLI; a ponte usa uma `OperationQueue` própria. | `2e1aca3`, `8f295bc` |
| **Vazamento acústico sem fone** | Sem fone, o mic capta o áudio do sistema pelos alto-falantes e a fala remota também aparece como "Você". Correção futura: "bleed gate" da RFC 02 (comparar a energia do mic com a do sistema). | RFC 02 |
| **Ponte Swift opcional** | `kage-core-audio` (`macos-process-tap`) e `kage-core-stt` (`macos-apple-speech`) só linkam Swift com a feature (o `build.rs` roda `swift build` em `OUT_DIR`). O padrão sem feature mantém `cargo test -p 'kage-core-*'` funcionando em qualquer SO e no CI Linux. As duas bibliotecas estáticas linkam juntas sem conflito de símbolos. | ADR-0004, RFC 07 §6.1.1 |
| **`KageMacFFI` é C** | Os tipos do ABI ficam em `Sources/KageMacFFI/include/kage_ffi.h`; os protótipos ficam em `native/macos-bridge/include/*.h`. Não declare o protótipo de uma função `@_cdecl` dentro do módulo que o Swift importa (gera conflito de símbolo). Ao mudar o ABI, incremente `KAGE_FFI_ABI_VERSION` **e** `EXPECTED_ABI_VERSION` no Rust. | — |
| **`.part` em uso** | `recover_on_startup` ignora `.part` modificado há menos de 30 s (gravação ativa de outro processo). O gravador da fatia 3 precisa fazer flush pelo menos a cada 1 s para isso continuar válido. | RFC 07 §6.1.1 |
| **Clippy `result_large_err`** | Erros que carregam `CoreCommand` precisam de `Box`; veja `CommandBusClosed`. | RFC 07 §6.1.1 |
| **Push pelo agente** | O sandbox do agente bloqueia o GitHub (SSH e HTTPS); o push precisa rodar fora do sandbox, com aprovação do usuário. | — |
| **Header novo em `KageMacFFI/include`** | O module map é um *umbrella directory*, mas o cache de módulos do clang não percebe arquivos novos: o Swift falha com `cannot find type …`. Rode `swift package clean --package-path native/macos-bridge`; nos builds via cargo, o cache fica em `target/*/build/kage-core-*-*/out/swift-build` (`cargo clean -p <crate>`). | 2026-12-07 |
| **Downloads pelo agente** | Baixar modelos/runtimes (`curl` para o GitHub) foi negado pela permissão; deixe um script idempotente (`scripts/fetch-vad-assets.sh`) para o mantenedor rodar. | 2026-12-07 |
| **CLI pedindo permissão (TCC)** | O TCC usa o Info.plist do **processo responsável**, que numa CLI é o terminal (Orca, Terminal, iTerm). Nenhum deles declara `NSSpeechRecognitionUsageDescription`, então o macOS mata a CLI com `SIGABRT` ao pedir a permissão. O crash real (2026-12-07) mostrava `responsibleProc: "Orca Agents"`. **Correção:** `kage_core_cli::tcc::ensure_responsible_or_exit()` no início do `main` relança o binário com *disclaim* (`responsibility_spawnattrs_setdisclaim`), e o TCC passa a ler o `Info.plist` embutido (`build.rs`). Para diagnosticar: `cargo run -p kage-core-cli --example tcc_check`. Efeito colateral: as permissões pertencem ao binário, e com assinatura ad-hoc cada rebuild pergunta de novo, até existir a assinatura `KageKoe Local Dev` (ADR-0003). Relatórios de crash ficam em `~/Library/Logs/DiagnosticReports/<binário>-*.ips`. | RFC 06 §3.4, decisão 4 |
| **Comandos encadeados (agentes)** | A política da organização proíbe encadear comandos Bash (`a && b`, `a; b`); o classificador bloqueia. Rode um comando por chamada (pipes `a \| b` são permitidos). Scripts inline (`python3 - <<EOF`) que editam vários arquivos também foram bloqueados: use a ferramenta de edição. | política da org |
| **`sync_all` no macOS** | A std já usa `F_FULLFSYNC`; não reimplemente com `fcntl`. | `atomic.rs` |

---

## 4. Marco 0 — Core Headless Testável (restante)

**Objetivo:** pipeline `Captura dual-track → Disco anti-crash → VAD → STT → SQLite FTS5 → kage-core` 100% headless no macOS, sem UI nem módulos externos.
**RFCs:** [01 §3.1, §3.3, §3.5](../rfcs/01-audio-stealth.md) · [02 §3, §4.3, §7.2](../rfcs/02-stt-diarization-router.md) · [04 §3.1](../rfcs/04-storage-templates-converter-scheduler.md) · [06 §3.4](../rfcs/06-build-packaging-security.md)

### 4.0 ✅ Process Tap validado em hardware real (2026-12-06)
```text
$ cargo run -p kage-core-audio --features macos-process-tap --example tap_probe -- 5
ABI v1 | Process Tap suportado: true | Mic TCC: Authorized
Sistema       246272 frames  48000 Hz x2  pico 0.8018  ✓ OK
Microfone     240000 frames  48000 Hz x1  pico 0.7396  ✓ OK
```
O tap entrega frames continuamente (inclusive em silêncio) e o mic está a 48 kHz mono no MacBook Pro.
**Troca de saída durante a captura:** ✅ validada em 2026-12-24 (sessão `5680cb95`), alto-falante ↔ WH-1000XM5 nos dois sentidos.
Códigos de erro, para diagnóstico futuro: −3 tap, −4 aggregate, −5 IOProc, −6 microfone negado. Se o sistema vier só com silêncio, libere em *Ajustes › Privacidade e Segurança › Gravação de Áudio do Sistema*.

### 4.1 Fatia 3: pipeline lock-free + gravador + VAD (✅ concluída e validada em hardware)
| Item | Status | Arquivos | Notas |
|---|---|---|---|
| Anel SPSC | ✅ | `kage-core-audio/src/ring.rs` | `PcmPacket` de 1024 amostras com formato em banda, drop counter atômico e `push_interleaved` RT-safe. |
| Wrapper macOS | ✅ | `src/macos.rs` | `MacProcessTapBackend: AudioCaptureBackend`; `BackendEvent::to_core_event` converte para `AudioDeviceSwitched`. |
| Ingestão | ✅ | `src/ingest.rs` | `AudioIngestWorker` (thread dedicada): disco primeiro, depois `AnalysisSink` 16 kHz mono por canal. **O VAD/STT pluga aqui**, implementando `AnalysisSink`. |
| `TccSilenceWatchdog` | ✅ | `src/watchdog.rs` | 2000 ms de zeros absolutos no início geram `AudioSilenceWarning` (permissão); desde a T42, 10 s de zeros depois de já ter havido som geram um aviso neutro por sequência. A gravação continua. |
| Gravador anti-crash | ✅ | `src/recorder.rs` | WAV próprio, sem `hound`: `audio.wav.part`, cabeçalho reescrito a cada 1 s, `sync_data` a cada 5 s, rename atômico. Teste de caos: ≥ 9 s recuperados de 10 s via `repair_wav_in_place`. |
| DSP | ✅ | `src/dsp.rs` | Downmix, `StreamResampler` (`rubato` FFT, recriado quando a taxa muda) e `DualTrackAligner` (`[mic, sistema]`, preenche com silêncio quando uma trilha atrasa mais de 500 ms). |
| Backend mock | ✅ | `src/mock.rs` | `MockAudioBackend` (seno/silêncio, sem perdas no modo rápido). Testes end-to-end com 48 kHz + 44,1 kHz. |
| Probe do pipeline real | ✅ validado (2026-12-06) | `examples/record_probe.rs` | `cargo run -p kage-core-audio --features macos-process-tap --example record_probe -- <seg> [auto\|default\|<UID>]`; ouça o WAV (esquerda = mic, direita = sistema). **Validado em hardware** com o fone Sony WH-1000XM5 conectado, depois de 3 rodadas de correção (`7085c41`, `b33a27e`, `bb793cc`): mic HAL direto, sem HFP, relógio nos alto-falantes embutidos. Os UIDs aparecem na lista do início. |
| Política do mic `auto` | ✅ | `KageMacAudio/InputDevices.swift` | Opcional desde a T40 (`--mic auto`; o padrão é `default`). Usa o padrão do sistema, exceto Bluetooth (HFP) ou **virtual** (ex.: *Perssua*, que é só um "meio de campo" de captação do app Perssua; BlackHole, Loopback): nesses casos usa o mic embutido. Virtuais continuam disponíveis via UID. |
| Auto-recuperação dos streams | ✅ | `KageMacAudio` + `src/ingest.rs` | Watchdog a cada 500 ms: um stream mais de 1,5 s sem frames é reconstruído, com evento `StreamRestarted` (ABI v2). Saltos de mais de 100 ms no relógio do host viram silêncio (`IngestReport.gap_filled_ms`). |
| Conversão para FLAC | ✅ (`4afe27c`) | `kage-core-storage/src/audio_codec.rs` + `session_store.rs` (`ensure_flac`) | Ao finalizar (e na recuperação, depois do reparo do `.wav.part`): `audio.wav` → `audio.flac` em streaming (`flacenc`), verificado amostra a amostra com `claxon`, e só então o WAV é apagado. É seguro contra crash em qualquer ponto (os dois arquivos presentes, FLAC que não confere). Falha na conversão não é fatal: mantém o WAV e preenche `FinalizedSession.audio_conversion_error`. Ficou no storage, e não no audio: ver RFC 07 §6.1.1. **Validado em hardware (2026-12-07):** gravação real de 31 s, verificada amostra a amostra, com o FLAC em 42% do tamanho do WAV. Desempenho: 0,14 s em release (cerca de 16 s por hora de reunião); em debug, as crates de codec/DSP são compiladas com `opt-level = 3` (`[profile.dev.package.*]` no `Cargo.toml`), o que reduziu de 8,3 s para 0,48 s. |
| VAD + segmentador | ✅ (2026-12-07) | `crates/core/kage-core-vad` | `SpeechSegmenter` (pré-roll, fala mínima, hangover, corte em `max_segment_ms` sem perder áudio, `push_events` com `Started`/`Continued`/`Ended`), presets da RFC 07 §1.2.3, `EnergyVad` (sem modelo) e `SileroOnnxVad` (feature `silero`, `ort = "=2.0.0-rc.15"` com `load-dynamic` e API 17: qualquer ONNX Runtime ≥ 1.17). |
| Silero em hardware | ✅ validado (2026-12-10, rodada 11) | `scripts/fetch-vad-assets.sh` (`da22b8b`) | Script corrigido para ignorar `*.dSYM/*` e validar a dylib com `file`; `live_probe` com `VAD: Silero v5` (6/6 reconhecidas, 0 erros) e `cargo test -p kage-core-vad --features silero -- --ignored` verde. **Hardened Runtime:** no app, a dylib vai assinada em `Contents/Frameworks/` (RFC 07 §1.2.1). |

**Desvios registrados (RFC 07 §6.1.1):** trait de backend síncrona com `CaptureSinks`, formato em banda nos pacotes, WAV 16-bit estéreo convertido para FLAC no storage (`§6.1.2`) e `meeting_default().max_segment_ms = 10 s` (`aa924ce`).

**Pronto quando:** o VAD segmenta a fala nos testes com mock e o `record_probe` gera um WAV audível nos dois canais; `clippy`, `verify-boundaries` e `cargo test` (com e sem a feature) estão verdes.

### 4.2 Fatia 4: STT ao vivo + CLI completa (**prioridade atual**, decidida em 2026-12-06)

> **Decisão (RFC 07 §6.1.2):** transcrição em tempo real **por canal** a partir do `AnalysisSink`. A ordem é Apple Speech (on-device) primeiro, depois os provedores de nuvem em streaming: Deepgram/AssemblyAI, OpenAI Realtime e Gemini Live. O disco continua gravando primeiro. Defina já agora a trait de streaming (`StreamingSttSession`: `push_audio` → hipóteses parciais/finais → `TranscriptSegmentReady`), para que os adaptadores de nuvem do Marco 2 só a implementem.
| Item | Status | Arquivos | Notas |
|---|---|---|---|
| Interface de streaming | ✅ | `kage-core-stt/src/streaming.rs` | `StreamingSttSession` (`begin_utterance`/`push_audio`/`end_utterance`), `SttStreamEvent` → `TranscriptSegment`, `LiveTranscriber` (VAD + sessão por canal; falha do provedor nunca para a segmentação). **Uma tarefa por fala**, guiada pelo VAD: legenda parcial ao vivo, texto final no hangover, nunca perto do limite de ~60 s do SFSpeechRecognizer (segmento máximo de reunião = **10 s** em `aa924ce`). Os provedores de nuvem do Marco 2 só implementam essa trait. **Atenção:** com Apple Speech, use a `SequentialRecognizer` em vez do `LiveTranscriber` quando houver mais de um canal (ver "Fila sequencial"). O `LiveTranscriber` continua valendo para provedores que aceitam sessões paralelas. |
| `KageMacSpeech` | ✅ validado no canal do mic | `Sources/KageMacSpeech/AppleSpeechEngine.swift`, `include/kage_mac_speech.h`, `KageMacFFI/include/kage_speech_types.h` | `SFSpeechRecognizer` on-device (`requiresOnDeviceRecognition`), callbacks numa `OperationQueue` própria (a main queue não roda numa CLI), nenhum callback após `destroy`. ABI de fala v1, separado do ABI de áudio v3. `.notDetermined` → `NEEDS_AUTHORIZATION` (correção da auditoria). **Falta:** backend `SpeechAnalyzer` (macOS 26, sem limite de duração; exige `AssetInventory`). |
| Adaptador Rust | ✅ | `kage-core-stt/src/apple.rs` (feature `macos-apple-speech`) | `AppleSpeechSession: StreamingSttSession`, `authorization_status`/`request_authorization`/`check_locale`. Testes sem TCC: ABI, status sem prompt, sessão sem permissão devolve `Auth`. |
| `__TEXT,__info_plist` | ✅ | `kage-core-cli/build.rs` + `kage-core-cli/macos/Info.plist` | Embutido no `kage-core` e nos exemplos (`launchctl plist __TEXT,__info_plist <bin>` para conferir). `CFBundleIdentifier` **provisório** `dev.miyake.kagekoe.core` até a decisão 4. |
| Probe ao vivo | ✅ validado com dois canais (2026-12-10) | `kage-core-cli/examples/live_probe.rs` (feature `macos-live`) | Ver `como-testar.md` §2d. **Rodada 3 (fila sequencial, voz + vídeo):** 5 de 5 reconhecidas, 0 erros, `Remoto:` com a fala do vídeo. **Rodada 1 (só mic):** 11 de 11 frases corretas, inclusive nomes próprios, com parciais ao vivo. **Rodada 2 (mic + vídeo do YouTube, sem fone):** o VAD detectou 12 falas no mic e 8 no sistema (níveis -18/-9 dBFS), mas só 9 frases saíram, com um `erro 301: Recognition request was canceled`. **Causa:** o `SFSpeechRecognizer` on-device cancela a tarefa em andamento quando outra é aberta no mesmo processo, então dois canais falando juntos perdem falas. **Correção:** `SequentialRecognizer` (uma fala por vez, finais em ~1–2 s, sem parciais) + `batch_transcribe` para comparar com o lote por canal. Sem fone, o mic também capta o vídeo pelos alto-falantes (vazamento; "bleed gate" da RFC 02 fica para depois). Pausas de ~0,7 s partem frases longas. |
| Fila sequencial | ✅ (validada em hardware, 2026-12-11) | `kage-core-stt/src/sequential.rs` | `SequentialRecognizer::{spawn, begin, push, end, submit, finish}`: uma fala por vez em todos os canais, em streaming com parciais quando o reconhecedor está livre (`live` em `SequentialStats` — 14/14 ao vivo na rodada 12), acumulando na fila se outro canal estiver falando; espera o final (duração + 10 s), refaz inteira se falhar ao vivo e segue mesmo se o final não vier. |
| Lote por canal | ✅ compila / ⏳ hardware | `kage-core-cli/examples/batch_transcribe.rs` | Lê o WAV em blocos de 1 s, separa os canais (esquerda = Você, direita = Remoto), reamostra para 16 kHz, VAD por canal e a mesma fila (`partials = false`). Grava `transcript-batch.txt`. **Base do `kage-core transcribe`.** |
| Orquestrador + `record` | ✅ validado (incl. crash `SIGKILL`, 2026-12-11) | `kage-core-cli/src/{recording,record}.rs` | `create_session` → ingestão em `<sessão>/audio.wav.part` → VAD por canal → `SequentialRecognizer` (`begin`/`push`/`end` com `partials = true`) → `Pumped` (parciais na barra de status, finais em `append_segments` + `TranscriptSegmentReady`); stop → `finalize_session` (FLAC) → `SessionCompleted`. Crash + `doctor` validado em hardware (`49,184 s` recuperados de `00:49`, `recovered`, 8 frases). **Desvio:** a CLI chama o orquestrador direto, sem `CommandBus` (o ator de comandos fica para o Marco 1). |
| CLI | 🟡 | `kage-core-cli/src/main.rs` | ✅ `record` (Ctrl+C/SIGTERM = stop, `--title`, `--mic-only`, `--pid`, `--mic`, `--lang`, `--tag`, `--duration`, `--no-transcribe`, `--json`). ⬜ `transcribe <arquivo>` (VAD + STT em lote) e `models {list,download,verify}`. |

**DoD do Marco 0 (RFC 07 §5):**
- `kage-core record` grava mic + áudio de chamada em dual-track, sem o indicador de *Screen Recording*.
- Depois de um `SIGKILL`, `kage-core doctor` recupera ≥ 90% do áudio.
- `kage-core search` responde em menos de 1 ms, ignorando acentos.

**Verificação:**
```bash
just test-core && just verify-boundaries
otool -L target/debug/kage-core | grep -E "AppKit|EventKit" && exit 1 || true
cargo run -p kage-core-cli --bin kage-core -- --help
```

---

## 5. Marco 1 — App Stealth macOS + Apple Speech + Whisper Worker + TCC

> **Plano de execução:** [`plano-app.md`](plano-app.md) (tarefas T43–T51, decisões e riscos). A tabela abaixo é o recorte da RFC; a fatia 3 já foi quase toda entregue nos lotes 3 a 6.

**Objetivo:** `KageKoe.app` stealth com assinatura persistente (TCC preservado entre builds), Apple Speech completo e `kage-worker-stt` isolado para Whisper.
**RFCs:** [01 §3.4, §3.5.4.B](../rfcs/01-audio-stealth.md) · [02 §3–§4](../rfcs/02-stt-diarization-router.md) · [06 §3, §4](../rfcs/06-build-packaging-security.md) · **ADRs:** 0002, 0003, 0006

| Fatia | Entregas | Arquivos principais |
|---|---|---|
| 1. Assinatura e instalação | `setup-macos-codesign.sh` com OpenSSL `-legacy`, detecção de CN duplicado e `set-key-partition-list`; assinatura inside-out (sem `--deep` final); `just build-macos`, `just install-macos`, `just package-macos-portable` | `scripts/`, `justfile` (receitas completas na RFC 06 §7.3) |
| 2. Shell stealth | `LSUIElement`, `ActivationPolicy::Accessory`, `NSPanel` não-ativável para o HUD, `sharingType = .none`, hotkeys `Cmd+Shift+R/H/M`, Panic Hide em menos de 16 ms, `ScreenShareWatcher` e ícone camaleão | `apps/desktop/src-tauri/*`, `native/macos-bridge/Sources/KageMacStealth/` + `include/kage_mac_stealth.h` (RFC 01 §3.5.4.B) |
| 3. Speech + worker Whisper | `kage-worker-stt` (novo binário em `crates/core/`): `whisper-rs` com CoreML+Metal, IPC binário via stdin/stdout, `idle_shutdown_secs`; `ModelManager` com download resumível em `.staging/` + SHA-256 | `crates/core/kage-worker-stt`, `kage-core-stt` (RFC 02 §4.1–§4.6) |
| 4. Frontend inicial | Lista de sessões, busca FTS5, player via `asset:`, editor Tiptap para `notes.md` (com conflito por SHA, já suportado por `save_manual_notes`), janela HUD | `apps/desktop/ui` (React/TS); comandos IPC na RFC 07 §2.4 |

**Atenção:**
- Tirar `apps/desktop/src-tauri` do `[workspace].exclude` quando o `ui/dist` existir.
- Os comandos IPC devem canonicalizar caminhos dentro de `WorkspacePaths::root_dir`; é proibido usar `plugin-fs` aberto ou `plugin-shell` genérico.
- A CSP estrita está na RFC 07 §1.2.3.

**DoD:**
- Reinstalar via `just install-macos` preserva 100% do TCC sem novo prompt.
- Em compartilhamento de tela inteira (OBS/Meet/Zoom) no macOS 15+/26, nenhuma janela aparece.
- O worker Whisper encerra sozinho e devolve a RAM/VRAM.

**Verificação:**
```bash
./scripts/setup-macos-codesign.sh && just build-macos && just install-macos
codesign --verify --deep --strict --verbose=2 /Applications/KageKoe.app
codesign -d -r- /Applications/KageKoe.app
cargo test --locked -p kage-core-stt -p kage-worker-stt
```

---

## 6. Marco 2 — Model Router + Summarizer + Conversor + Scheduler + CLI `kage`

**Objetivo:** atas estruturadas no estilo Granola, PDF/DOCX sem ferramentas externas e exportações automáticas e resilientes.
**RFCs:** [02 §6–§8](../rfcs/02-stt-diarization-router.md) · [04 §3.2–§3.5](../rfcs/04-storage-templates-converter-scheduler.md) · [06 §6.3](../rfcs/06-build-packaging-security.md) · **ADRs:** 0004, 0005, 0006, 0007

| Fatia | Entregas | Notas |
|---|---|---|
| 1. Router e filas | `ResilientRouter`, `CircuitBreaker` (**✅ já implementado em `b4ce32f`**: sonda única RAII, `Retry-After`, cooldowns de credencial/cota), `PrivacyProfile::AirGappedLocalOnly` estrutural, trait `DurableJobQueue` em `kage-core-router` (**sem rusqlite**), `SqliteRouterJobQueue` (`router_jobs`) + `PipelineJobQueue` (`pipeline_jobs`) em `kage-core-storage` (nova migração `core_storage` v2, DDL na RFC 07 §3.3 tabelas 9–10), `SecretVault` (`OsKeyringVault` com `keyring = "3"`, `PortableAgeVault` com `age = "0.11"`), clientes BYOK | Ao criar `pipeline_jobs`: `finalize_session` insere o job **na mesma transação** antes de publicar `SessionCompleted` (outbox), e `recover_on_startup` passa a preencher `stale_jobs_requeued`. |
| 2. Summarizer | Fusão `notes.md` > transcript > metadata, Map-Reduce, `minijinja` + frontmatter (`serde_yml`), escrita atômica de `summary.md`, tabela `summaries` | Templates em `templates/summaries/` (já existem 2); `SessionStore::update_summary` precisa ser criado no storage. |
| 3. Conversor | `comrak` → `DocumentIr` → `KageTypstWorld` (sandbox, sem rede, fontes embarcadas) + `docx-rs` + HTML/TXT/SRT/VTT | **Pode começar já**: é Rust puro e não depende dos Marcos 0–1. Inclua o teste de injeção `#read("/etc/passwd")` (RFC 07 risco #7). Tema inicial: `templates/pdf/executive-clean.typ`. |
| 1b. STT em nuvem por streaming | Adaptadores da trait de streaming do Marco 0: **Deepgram / AssemblyAI** (WebSocket), **OpenAI Realtime** (`gpt-4o-transcribe`) e **Gemini Live**, via `tokio-tungstenite` (rustls), chaves BYOK no `SecretVault`, failover pelo `ResilientRouter` | Decisão de 2026-12-06 (RFC 07 §6.1.2). Bloqueado estruturalmente em `AirGappedLocalOnly`. Cada canal é um stream separado, para manter "Você" vs "Remoto". |
| 4. Workflows + `apps/cli` | **Escrever antes a RFC 08 (workflows).** Motor genérico: gatilhos (cron, fim de sessão, tag, evento de calendário, manual) + passos encadeados (resumir, converter, exportar, prompt LLM, webhook) em TOML, duráveis via `pipeline_jobs`. As exportações agendadas viram um tipo de workflow. | Decisão de 2026-12-06 (RFC 07 §6.1.2). Itens herdados do scheduler: `croner` + `chrono-tz`, catch-up coalescido, lock `fs2` em `AppRuntimeDirs.locks_dir`, hash incremental, destinos LocalFolder/S3/SFTP/WebDAV/Webhook, `kage run-scheduled-exports`, LaunchAgent `StartInterval=300` com logs em `~/Library/Logs/dev.miyake.kagekoe/` | Criar `apps/cli` (binário `kage`) e adicioná-lo ao workspace. Os segredos dos destinos ficam só no `SecretVault`. |

**DoD:**
- Em `AirGapped`, nenhum socket externo é aberto.
- `429`/`5xx`/offline aciona failover ou fila.
- PDF/DOCX válidos em menos de 100 ms, sem Pandoc/LaTeX/Chrome.
- Catch-up único após suspensão, e a segunda execução pula 100% dos arquivos inalterados.

**Verificação:**
```bash
just test-core && just verify-boundaries
cargo test --locked -p kage-core-router -p kage-mod-summarizer -p kage-mod-converter -p kage-mod-scheduler -p kage-cli
launchctl print "gui/$(id -u)/dev.miyake.kagekoe.exporter"
```

---

## 7. Marco 3 — Calendários + Paridade Windows/Linux + Diarização & Parakeet

**Objetivo:** automação por agenda, captura e stealth nativos em Windows/Linux e diarização offline com voiceprints.
**RFCs:** [05 (inteira)](../rfcs/05-calendar-integrations.md) · [02 §5, §4.5](../rfcs/02-stt-diarization-router.md) · [01 §3.2](../rfcs/01-audio-stealth.md) · [06 §5.4–§5.5, §7.4](../rfcs/06-build-packaging-security.md) · **ADR:** 0008

| Fatia | Entregas | Notas |
|---|---|---|
| 1. Calendários | `EventKitCalendar` (`KageMacCalendar`), Google (PKCE + `syncToken`), Outlook Graph (PKCE + delta, tratamento de `AADSTS90094`), CalDAV iCloud, `.ics`, `RecurrenceExpander` (`rrule` + mapa Windows TZID → IANA), dedup em 3 chaves, tabelas `calendar_*`, `MeetingAutomationEngine` | **Decisões aceitas:** Client ID OAuth próprio (chaves `google_oauth_client_id`/`outlook_oauth_client_id` já no exemplo de config) e `language_hint` por calendário com `default_language_hint` como fallback, **sem inferência**. As migrações usam `component = "mod_calendar"` via `Database::apply_migrations`. Refresh single-flight por `source_id` (teste wiremock: 10 refreshes geram 1 POST). |
| 2. Diarização + Parakeet | `pyannote-segmentation-3.0` + WeSpeaker ONNX, `SqliteVoiceprintStore` (trait em `kage-core-diarization`, impl no storage), bônus de `SpeakerHint`, EMA, busca híbrida FTS5 + `sqlite-vec` (RRF, `search_hybrid`), Parakeet TDT no worker | **Clean-room** (RFC 02 §5.1). Atenção à armadilha de nomes de coluna do FTS5/vec0. |
| 3. Windows e Linux | `WinWasapiBackend` (Process Loopback por PID + preenchimento de silêncio via QPC), `WDA_EXCLUDEFROMCAPTURE`, Task Scheduler, NSIS/ZIP; `LinuxPipeWireBackend` + fallback PulseAudio, `systemd --user`, AppImage/deb; CI `.github/workflows/ci-release.yml` | O CI deve rodar `just test-core && just verify-boundaries` nos 3 SOs (no Linux/Windows sem a feature Swift). `effective_exe_dir` já trata AppImage. |

**DoD:**
- Uma reunião detectada pré-preenche `metadata.json`, injeta hotwords, inicia e encerra conforme a política e reconhece palestrantes recorrentes.
- O CI fica verde nos 3 SOs.
- Drift WASAPI abaixo de 20 ms em 5 min.

---

## 8. Marco 4 — Voice Studio + Ditado Global + Gateway MCP/OpenAI + Criptografia

**Objetivo:** síntese e clonagem de voz, timeline multi-track, ditado universal, integração com agentes via MCP e criptografia opt-in de ponta a ponta.
**RFCs:** [03 (inteira)](../rfcs/03-voice-studio-voicebox.md) · [06 §6](../rfcs/06-build-packaging-security.md) · **ADRs:** 0005, 0006

| Fatia | Entregas | Notas |
|---|---|---|
| 1. Ditado global | `CaptureMode::MicOnly` efêmero (zero arquivos em `recordings/`), pílula não-ativável, guarda `IsSecureEventInputEnabled()`, colagem com restauração do clipboard por `changeCount` | Reutiliza o pipeline de áudio + VAD (`dictation_default`) + STT do Marco 0. |
| 2. Voice Studio | Tier A Kokoro ONNX; Tier B sidecar `uv` + FastAPI em `AppRuntimeDirs.runtimes_dir` (token efêmero, `idle_shutdown` de 15 min, LRU de 1 modelo); Tier C remoto; clonagem de ~10 s; *Meeting-to-Podcast* via porta `PodcastScriptGenerator`; mixer (`symphonia`, `rubato`, ducking, −16 LUFS, MP3 CHAP/CTOC e M4B) | Os tipos de `voice_profiles`/`stories`/`story_tracks` usam `component = "mod_voice_studio"`. Exigir `consent_confirmed` na clonagem. `mp3lame` (LGPL) fica atrás de feature. |
| 3. Gateway MCP/OpenAI | `axum` em `127.0.0.1:17495` (proteção contra DNS rebinding/Host + Bearer), `/v1/audio/speech`, `rmcp` (`stdio` via `kage mcp stdio` + Streamable HTTP `/mcp`) com 10 tools, 5 resources e 2 prompts | Somente leitura do storage via pool; escrita só pelo ator. |
| 4. Criptografia | Feature `encrypted-db` (SQLCipher via `bundled-sqlcipher-vendored-openssl`), streaming `age` direto para `.opus.age.part`, `kage vault {encrypt-db,decrypt-db,encrypt-session,rotate-keys}`, `.githooks/pre-commit` | **Decisão aceita: `confidential_only`**: só sessões com tag confidencial (`confidential_tags` na config) são cifradas. É obrigatório gerar `recovery-key.txt`. A recuperação de `.age.part` exige um caminho novo em `recover_on_startup`. |

**DoD:**
- O ditado cola em qualquer editor e respeita SecureInput.
- Clone de 10 s e podcast M4B/MP3 sem reter RAM após o idle.
- Um cliente MCP lista 10 tools e 5 resources.
- Uma sessão confidencial grava zero bytes em texto claro.

---

## 9. Backlog transversal

- [ ] **RFC 07 → `Accepted`:** só falta `docs/architecture/diagrams/` (diagramas editáveis do DAG, do ER e do fluxo de captura).
- [x] ~~Errata da RFC 07~~ (mantenedor, `dd95e5a`) e itens automáticos da auditoria (`4afe27c`, `b4ce32f` + docs). O que resta está na **§6 de [`validation-and-improvements.md`](../rfcs/validation-and-improvements.md)**: checagem de `Float32` no tap (precisa de hardware), `ResilientRouter::execute` + streaming, scripts de codesign/instalação (precisam ser executados pelo mantenedor) e diagramas.
- [ ] **Decisões em aberto da auditoria (§5):** 1) janela `hud` (`tauri-nspanel` × `NSPanel` nativo, Marco 1); 2) diarização em processo × worker (Marco 3); 3) G2P do Kokoro sem GPLv3 (Marco 4); **4) identidade TCC das CLIs (bloqueia o `__info_plist` da fatia 4)**; 5) banner nas RFCs 01–06 × reescrita (banner aplicado como interino).
- [x] ~~PR para `main`~~: PRs #1 e #3 integrados.
- [x] ~~Remover `tracing`/`authors`/`repository` do workspace~~ (feito em `d308d34`). Ainda restam dependências não usadas nos stubs `kage-mod-*` (avisos do cargo).
- [x] ~~`brew install just` na máquina~~ (instalado).
- [x] ~~CI mínimo antecipado~~ (T20 e T30: jobs Linux e macOS).
- [x] ~~Logs estruturados com redação de segredos~~ (T19).

## 10. Ao terminar uma fatia

O checklist completo e o critério de parada estão em [`definition-of-done.md`](definition-of-done.md). Resumo:

1. Rode `cargo fmt --all --check`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` e `./scripts/verify-boundaries.sh`, **um por vez** (sem `&&`). Se mexeu na ponte, rode também `swift build --package-path native/macos-bridge`.
2. Registre desvios da RFC em **RFC 07 §6.1.1** e no ADR afetado.
3. Atualize as tabelas das seções 1 e 3 deste documento, o status em [`tarefas.md`](tarefas.md) e o [`MEMORY.md`](../../MEMORY.md) (estado + diário).
4. Faça um commit Conventional por fatia (`feat(core): …`, `feat(macos-bridge): …`).
