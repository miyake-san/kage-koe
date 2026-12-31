# MEMORY.md: estado vivo do kage-koe

> **Todo agente (Claude, Codex, Antigravity…) começa por aqui e termina atualizando este arquivo.**
> Ele diz **onde estamos, o que está em andamento e por onde começar**. O detalhe fica nos documentos linkados abaixo; aqui fica só o essencial, curto.
>
> **Regra de atualização:** ao fim de **cada iteração** (uma tarefa, uma fatia, uma rodada de testes em hardware), atualize **Estado atual**, **Em andamento** e acrescente uma linha no **Diário** (a mais nova no topo).
> **Em execução paralela** (vários subagentes), **só o orquestrador edita este arquivo**. Os subagentes devolvem as informações no relatório final (ver [DoD §4](docs/handoff/definition-of-done.md#4-relatório-final-obrigatório)).

---

## Estado atual (2026-12-30)

- **Marco 0 fechado. Marco 1 (app macOS) na `main` em aceite final:** todos os lotes 1 a 13 (T01–T52) já estão na `main` (PRs #1 `6f5082a`, #3 `36a0ba0`, #4 `8d66582`, #5 `4c770c2` e **#6 `b038219`**). O app foi instalado em 2026-12-30 e passou nas etapas 1 a 3 do aceite ([`como-testar.md` §2x](docs/handoff/como-testar.md), `1dd886f`): instalado com certificado local, `doctor` com Silero v5 e ONNX Runtime do bundle, uso essencial aprovado. Faltam as etapas 4 (compartilhamento de tela) e 5 (casos raros). HUD decidido: **nativo em Swift**. A [`ADR-0009`](docs/adrs/0009-competitive-benchmark-and-feature-coverage.md) (benchmark de TypeWhisper, VoiceInk, Voicebox, Humla e Anarlog) foi **aceita em 2026-12-30**: blocos B1–B4 e gatilho do shell (Tauri v2 vs GPUI) aprovados; C adiado pós-Marco 4; D confirmado como rejeitado.
- **Lote 10 (base do app)**, checagens verdes; pendências na seção "Lote 10" de [`tarefas.md`](docs/handoff/tarefas.md):
  - **T43 ⏳ mantenedor:** assinatura e instalação; os scripts reais nunca foram executados ([`como-testar.md` §2w](docs/handoff/como-testar.md)).
  - **T44 ⏳ hardware com o app:** `session_actor`, provado com áudio simulado.
  - **T45:** detalhe da sessão, marcadores e recuperação que reconcilia disco e índice. **T46:** `config.toml` e Silero sem variáveis de ambiente.
- **T52 (lote 11):** trava de "sessão em uso" (`_system/session-locks/`); a recuperação não toca em sessão viva de outro processo, e o app já pode chamar `recover_on_startup` ao abrir. Quem cria sessão chama `hold_session` antes de `create_session`.
- **Testes de hardware cansam o mantenedor:** junte o que faltar no aceite final do app (T51) e só peça uma rodada antes disso se ela bloquear o trabalho.
- **Lote 9 integrado** (T40–T42) e validado em hardware em 2026-12-28 (T41 só em áudio gravado); pendências na seção "Lote 9" de [`tarefas.md`](docs/handoff/tarefas.md):
  - **T40:** o `record` segue a entrada padrão do macOS (`--mic default`), reabre o mic na troca e cai em outro com aviso.
  - **T41:** o VAD de energia não aprende fala contínua como ruído. Música e vozes ao fundo contam como fala.
  - **T42:** 10 s de zeros depois de som geram um aviso neutro.

- **Lote 8 integrado** (2026-12-21), checagens verdes na árvore final; detalhes na seção "Lote 8" de [`tarefas.md`](docs/handoff/tarefas.md):
  - **T35:** `serde_yml`/`libyml` (Dependabot #1 e #2) trocados por `serde-saphyr =3.1.0`, com teto e orçamento contra YAML hostil. Alertas do `zip` (#3–#12) dispensados (rota D).
  - **T37:** `stream_notice` na lib (testes no CI Linux), `has_speech` no STT, `SequentialStats.finals` só com fala. **T39:** 6 dependências não usadas fora; `actions/cache@v6`.
  - **T38 ⏳ hardware** ([`como-testar.md` §2u](docs/handoff/como-testar.md)): lacuna longa em pedaços (588 MiB → 1,34 MiB em 20 min), atraso do reamostrador compensado (análise 10–15 ms → < 1 ms). Revisor independente em 2 rodadas: 1 importante (trilha deslocada com backlog no anel), corrigido e re-revisado.
  - `fix(storage)` do fsync do diretório sem pai (`f0c3630`), revisado.

- **Lote 7 (correções do hardware de 2026-12-18) integrado** (2026-12-20); todas ⏳ hardware, roteiro em [`como-testar.md` §2t](docs/handoff/como-testar.md):
  - **T31:** arquivo e análise na mesma linha do tempo a partir de `T0`; o silêncio em dobro de uma trilha que para e volta foi confirmado e corrigido. Revisor independente: 1 bloqueante e 1 importante, corrigidos antes da integração.
  - **T32:** finais sem fala (`"."`, `[BLANK_AUDIO]`) descartados.
  - **T33:** watchdog do tap ocioso com recuo e saída limpa; `KAGE_TAP_WATCHDOG=off` para diagnóstico.
  - **T34:** `speech status` pede a permissão; `--no-prompt` só consulta.
  - Pendências na seção "Lote 7" de [`tarefas.md`](docs/handoff/tarefas.md).

## Estado em 2026-12-18

- **Lote 6 no `origin`** (push aprovado, `2db8258`) e **CI verde pela 1ª vez** (run 50289365775, Linux e macOS).
- **Hardware 2026-12-18** (detalhe na seção "Hardware em 2026-12-18" de [`tarefas.md`](docs/handoff/tarefas.md)):
  - validadas **T10** (SpeechAnalyzer 14/14 e legado 11/11 no `live_probe`), **T17** e **T23** (`whisper-metal` compilou e transcreve pela CLI), **T18**, **T22** e **T29**;
  - pelo CI, **T20**, **T21** e **T30**.
- **Achados que viram o lote 7 proposto (T31–T34, aguarda o "pode seguir"):**
  - **T31, importante:** os timestamps ao vivo da trilha que começa atrasada ficam adiantados pelo atraso (8,96 s na sessão `1b0b6fba`), o que também desalinha o bleed gate; o arquivo está certo.
  - **T32:** finais só com pontuação (`"."`).
  - **T33:** o watchdog reconstrói o tap ocioso a cada 3 s.
  - **T34:** `speech status` antes da 1ª permissão.
- **T15 com chave real:** o Gemini respondeu 503 (sobrecarga do provedor, classificado como `Transient`); falta só repetir.

- **Lote 6 (onda 2) integrado** (2026-12-16) em 3 sublotes, checagens verdes na árvore final (fmt, test com 657 passados / 0 falhas / 9 ignorados, clippy `-D warnings`, clippy `macos-live`, `swift build`, `verify-boundaries`). Sem revisores independentes (limite de uso); o orquestrador conferiu a migração v4 e o escape do HTML. Detalhes e pendências na seção "Lote 6" de [`tarefas.md`](docs/handoff/tarefas.md).
  - ✅ **T19** logs com redação; **T26** `kage-worker-protocol` (ciclo stt ↔ worker acabou); **T27** `DocumentIr` estruturado (PDF idêntico); **T28** análise num thread próprio (sink lento não atrasa o disco: AGENTS.md §3 cumprido).
  - ⏳ hardware: **T29** idioma por segmento (storage v4), **T18** `transcribe --session`, **T22** `speech status|install` (ABI do Speech v3), **T23** `transcribe --engine whisper`. ⏳ GitHub: **T30** checkout SHA-256 do CI.
  - **CI:** o 1º run (49834538613) falhou no checkout porque o repositório é SHA-256; a T30 corrige, mas só roda depois do próximo push (não aprovado ainda).
- **Lote 5 (onda 2) integrado** (2026-12-16), checagens verdes na árvore final (fmt, test com 563 passados / 0 falhas / 7 ignorados, clippy `-D warnings`, clippy `macos-live`, `verify-boundaries`). Revisores independentes em T24, T25, T21 e T15: nenhum bloqueante; os achados importantes foram corrigidos pelos subagentes antes da integração.
  - **T25** — contrato da `DurableJobQueue` com `now_ms` separado do lease, fencing por `&JobLease` (`LeaseLost`), teto único de 12 tentativas, `ProviderFailure::Unavailable` (failover imediato).
  - **T24** — `ingest.rs` grava cada bloco no `.wav.part` antes da análise; pânico do sink isolado (`catch_unwind`, evento `AudioAnalysisDisabled`); flush/fsync também com as trilhas paradas. Um sink **lento** ainda atrasa a drenagem: T28.
  - **T21 ⏳ CI Linux** — PDF num processo filho (`kage __pdf-worker`), timeout 30 s, limite 1 GiB; `kage convert --to pdf` usa o worker. **O código só-Linux nunca foi compilado aqui.**
  - **T16 ⏳ hardware** — bleed gate (`kage-core-cli/src/bleed.rs`) e `--lang-remote`; roteiro em [`como-testar.md` §2n](docs/handoff/como-testar.md).
  - **T15** — crate `kage-mod-llm` (Anthropic, OpenAI, Gemini, Ollama) sobre o `ResilientRouter`, chave do cofre só por `https` fora do loopback; `summarize_and_persist`. Teste com chave real opcional (§2o).
- **Onda 2 aberta.** O mantenedor decidiu (2026-12-15): RFC 08 com a **A2** aceita; `ArtifactHashStore` sobe para `kage-core-bus` (opção a); crate dos clientes LLM = `kage-mod-llm`; Whisper com SHA-256 oficial (`ggml-large-v3-turbo-q5_0` e `ggml-tiny`, em `tarefas.md`); perguntas da RFC 08 §6 resolvidas pelo orquestrador. Divisão aprovada: lote 4 = T13, T14, T17, T20; lote 5 = T15, T16, T21 (+ T24 e T25, acrescentadas pelo orquestrador por delegação); lote 6 = T18, T19, T22, T23 (+ T26 e T27). **O lote 4 está integrado** (2026-12-15), checagens verdes (fmt, test, clippy `-D warnings`, `clippy macos-live`, `verify-boundaries`):
  - **T14** — `SqliteRouterJobQueue` + `SqliteArtifactHashStore` em `kage-core-storage` (migração v3); `ArtifactHashStore` agora em `kage-core-bus`. Revisor: sem bloqueantes.
  - **T17 ⏳ hardware** — `kage-worker-stt` (protocolo binário, `idle_shutdown`) + `WhisperWorkerProvider`; catálogo com `whisper-large-v3-turbo-q5_0` e `whisper-tiny` (SHA-256 oficial). **A feature `whisper` nunca foi compilada (sem `cmake`)**: roteiro em [`como-testar.md` §2k](docs/handoff/como-testar.md).
  - **T13** — emissor Typst + DOCX com texto sempre escapado (revisor: sem fuga; 4 ajustes) e o binário **`kage convert`** (`apps/cli`). Benchmark do PDF: mediana 20,6 ms.
  - **T20 ⏳** — CI (`.github/workflows/ci.yml`, jobs linux e macOS) e 3 diagramas Mermaid; o CI só roda depois do push.

- **Branch:** `main` (`b038219`, merge do PR #6) contém todos os lotes **1 a 13** (PRs #1 `6f5082a`, #3 `36a0ba0`, #4 `8d66582`, #5 `4c770c2` e #6 `b038219`). A `ADR-0009` aceita e este sync de docs estão na branch local `miyake-san/docs-sync-post-main` (aguardando push/PR). Push só com aprovação explícita.
- **Onda 1 concluída: as 12 tarefas (T01–T12) estão integradas, checagens verdes** (fmt, test, clippy `-D warnings`, `verify-boundaries`; mais `swift build` e clippy `macos-live` na T10). Resta uma validação em hardware: a T10. O que o **lote 3** trouxe:
  - **T04 motor PDF Typst** — `kage-mod-converter/src/pdf/`: `KageTypstWorld` com FS virtual em memória (sem disco real, sem rede), fontes Inter 4.1 e JetBrains Mono 2.304 (OFL 1.1) embutidas, `render_pdf` determinístico, `typst =0.15.1`. Benchmark em `--release`: 1ª chamada 19 ms, mediana 1,2 ms. Sandbox auditada por revisor: 37 documentos hostis, nenhum escapa. **Limites conhecidos** (sem timeout/memória, WASM via `plugin`, teto de 65.535 `FileId`, cache do `comemo`): rodar em worker com timeout (T21).
  - **T08 scheduler** — `kage-mod-scheduler`: cron (croner + chrono-tz, DST testado), catch-up coalescido, lock `fs2`, plano incremental por SHA-256 (`ArtifactHashStore` em memória), destino `LocalFolder` atômico com nomes sanitizados. Sem loop nem SQLite.
  - **T09 calendário** — `kage-mod-calendar`: RRULE/RDATE/EXDATE/RECURRENCE-ID, mapa TZID Windows → IANA, links de reunião, dedup por 3 chaves, `ICalFeedProvider` (`.ics` local). Sem OAuth/CalDAV/EventKit.
  - **T10 `SpeechAnalyzer`** — `kage-core-stt` + ponte Swift: backend `SpeechAnalyzer` (macOS 26) com fallback ao `SFSpeechRecognizer`, `AppleSpeechBackend::{Auto, Analyzer, Legacy}`, env `KAGE_APPLE_SPEECH_BACKEND`, download de assets só explícito, ABI do Speech v2. **⏳ hardware** ([`como-testar.md` §2j](docs/handoff/como-testar.md)).
- **O que o lote 2 trouxe:**
  - **T02 `kage-core models`** — `ModelManager`/`HttpModelManager` (`kage-core-stt`, feature `model-download`): download resumível (Range), SHA-256 e swap atômico; CLI `models list|download|verify|remove`. Catálogo: `silero-vad-v5` (SHA via TOFU do fetch script); **Whisper fora (pendência: fixar SHA-256 oficial)**.
  - **T03 conversor** — `kage-mod-converter`: `DocumentIr` (comrak GFM) → HTML sanitizado / TXT / SRT / VTT; PDF/DOCX devolvem “ainda não suportado” (T04, lote 3).
  - **T07 summarizer** — `kage-mod-summarizer`: fusão (notas > transcrição > metadados), templates MiniJinja *strict*+frontmatter YAML, map-reduce determinístico e anti-injeção de prompt; `LlmClient` injetado (mock).
  - **T11 SecretVault** — `kage-core-storage/src/vault/`: `PortableAgeVault` (age+passphrase, escrita atômica, `secrets.vault.age`) + `OsKeyringVault` (keyring v3); fábrica por modo. Testes de Keychain ficam `#[ignore]` (o mantenedor roda).
  - **Marco 0:** com a **busca medida (37 µs)**, `transcribe` (T01) validado e `models` (T02) integrado, **só falta a troca de saída de áudio (§4.0)** para fechar o Marco 0.
  - **T06 storage v2** — migração `core_storage` v2 (router_jobs/pipeline_jobs/summaries), `PipelineJobQueue`, outbox `summarize_session` em `finalize_session`, `update_summary`, requeue de stale jobs, e **benchmark da busca**: mediana `37,4 µs` em --release (1.000 sessões × 50 segmentos) — fecha o item "busca < 1 ms" do Marco 0.
  - **T05 router** — `RoutedProvider` + `ResilientRouter::execute` (retry/backoff+jitter, `Retry-After`, failover), `AirGappedLocalOnly` estrutural, `DurableJobQueue` + `InMemoryJobQueue`, `select_streaming`.
  - **T12 RFC 08 — Workflows** — `docs/rfcs/08-workflows.md` (gatilhos + passos encadeados via `pipeline_jobs`), lida pela T08 (lote 3).
- **Marco 0, fatia 4, quase pronta.** (O que já estava validado em hardware: captura dual-track à prova de crash → FLAC, Silero v5, Apple Speech ao vivo 14/14, `record`/`doctor`, `transcribe`, `models download`, Keychain.)
- **Marco 0 fechado em 2026-12-24** (critérios em [DoD §5](docs/handoff/definition-of-done.md#5-dod-do-marco-0-status)): o último item, a troca de saída durante a captura (§4.0), passou na sessão `5680cb95`.
- **Marco 2 e 3:** blocos de base prontos (ver [handoff §1](docs/handoff/marcos-0-4.md)). O que falta neles vem depois do app.

## Por onde começar

1. Leia [`docs/handoff/definition-of-done.md`](docs/handoff/definition-of-done.md): o que conta como "pronto" e **quando parar**.
2. Pegue uma tarefa ⬜ em [`docs/handoff/tarefas.md`](docs/handoff/tarefas.md). Cada uma tem área de arquivos, leitura obrigatória e critérios de aceite.
3. Para o contexto completo: [`docs/handoff/marcos-0-4.md`](docs/handoff/marcos-0-4.md) (handoff: regras, armadilhas, histórico de hardware) e [RFC 07 §5](docs/rfcs/07-master-blueprint.md#5-roadmap-de-implementação-incremental-marcos-0-a-4) (roadmap canônico).
4. Rodar em hardware: [`docs/handoff/como-testar.md`](docs/handoff/como-testar.md).
5. Para rodar vários agentes em paralelo: [`docs/handoff/prompt-paralelo.md`](docs/handoff/prompt-paralelo.md) (3 lotes de 4, em sequência; cada lote parte do anterior já integrado).

## Em andamento

| Tarefa | Agente / branch | Desde | Observação |
|---|---|---|---|
| Aceite do app (§2x) | mantenedor | 2026-12-30 | Etapas 1 a 3 ✅ em 2026-12-30 (instalado, `doctor` com Silero v5, uso essencial aprovado). Faltam a 4 (compartilhamento de tela) e a 5 (casos raros). Todos os lotes 1 a 13 já estão na `main` (PRs #1, #3, #4, #5 e #6 `b038219`); a `ADR-0009` aceita e o sync de docs estão em `miyake-san/docs-sync-post-main`. |

**Branches do lote 13 mantidas** (worktree já removido; âncora `onda2-lote13-base`): `worktree-agent-acccc74074fdf72ce` (T51 `b553bf0`, `de2e9ae`, `3da924b`, `f5e45e8`, `f4d42fe`).

**Branches do lote 12 mantidas** (worktrees já removidos; âncora `onda2-lote12-base`): `worktree-agent-ab7711ac1ae0ca2f9` (T50 `7a1876f`, `e68ee93`), `worktree-agent-abf8ffd44240cc3b4` (T49 `7c43353`, `7563652`, `647d157`).

**Branches do lote 11 mantidas** (worktrees já removidos; âncora `onda2-lote11-base`): `worktree-agent-af0f7704cb4f7fa90` (T52 `e2c5038`, `e6b9995`), `worktree-agent-a0fd71153e7380548` (T48 `8d1c9c9`), `worktree-agent-a6eb50002de6503d3` (T47 `a16497a`, `04ddfe8`).

**Branches do lote 10 mantidas** (worktrees já removidos; âncora `onda2-lote10-base`): `worktree-agent-ab34d8a1a78aed4d2` (T43 `d46907f`, `efec507`), `worktree-agent-a15200b934f0ba4e2` (T46 `e6dd370`), `worktree-agent-adba64726a56d6d87` (T45 `7ee0c01`, `9e1f71a`), `worktree-agent-ab903a46b02359855` (recuperação `0c4a174`, `be1b2e1`), `worktree-agent-a7ac44efad72935a5` (T44 `e7b0406`, `47cad78`, `7463988`). Podem ser apagadas depois do push.

**Branches do lote 9 mantidas** (worktrees já removidos): `worktree-agent-aba9a2627a294e72a` (T41 `2b7ad26`), `worktree-agent-ae2bf78e8534d6c3a` (T42 `cb717e6`), `worktree-agent-a5538e0d4f53f9d4c` (T40 `7be7b63`, `ee71489`). Podem ser apagadas depois do push.

**Branches do lote 8 mantidas** (worktrees já removidos): `worktree-agent-abb7db90e25439113` (T38 `daab45f`, `682af73`), `worktree-agent-a4302eda6c473e2b0` (T37 `ae3a5d4`), `worktree-agent-a2466260073ed1bac` (T39 `7346cf9`), `worktree-agent-a0e2a811a278ed237` (T35 `eb402d4`). Podem ser apagadas depois do push.

**Dependabot (decisão 2026-12-21):** `zip` (#3–#12) dispensado no GitHub como `not_used` (rota D: só leitura/extração; `docx-rs` 0.4.22 exige `zip ^8.6.0`; reavaliar quando houver `docx-rs` novo); `serde_yml`/`libyml` (#1, #2) saíram do lock na T35, e os alertas fecharam com o merge do PR #3. O `build.rs` (rpath Swift em bins e examples) foi commitado em `e8e8cb3`.

**Branches do lote 7 mantidas** (worktrees já removidos): `worktree-agent-a8b9b3c9d8a1e5b46` (T31 `e86a280`, `b7e32d0`), `worktree-agent-ad421f4c791590c7f` (T32 `9f93d4d`), `worktree-agent-a268dc92499e83de1` (T33 `8a61052`), `worktree-agent-a1baa94fca0e7bcff` (T34 `85d64d0`). Podem ser apagadas depois do push.

**Branches do lote 6 mantidas** (worktrees já removidos): `worktree-agent-a83baa3d323cb930d` (T29 `156ca0a`, `6be4fd7`), `worktree-agent-a069827be50ca3d27` (T30 `d4e877b`), `worktree-agent-a8d70c1851c5f816c` (T27 `c37e2fc`), `worktree-agent-a066d5dcf6afaf359` (T19 `37e2f85`, `59733bb`), `worktree-agent-a06b44c6ff6730b69` (T26 `9eaff67`), `worktree-agent-a5f0fd72c06f40b14` (T22 `9e26c2f`), `worktree-agent-a52d09de8cf2019d9` (T18 `e3caf64`), `worktree-agent-a6e24fcbfdd1dcf50` (T28 `08ac3d2`), `worktree-agent-aaf82abdecadd10fd` (T23 `1413ec1`). Podem ser apagadas depois do push.

**Branches do lote 5 mantidas** (worktrees já removidos): `worktree-agent-a19d29ec6fa86e588` (T24 `860d124`, `6b7bebc`), `worktree-agent-aa9d3dff9892a1712` (T25 `895718c`, `9719b5a`), `worktree-agent-a7e4081b83dd17126` (T21 `6baea7e`, `446c5bb`), `worktree-agent-a214378ee642d1a6d` (T16 `f82888e`), `worktree-agent-a0ab35a37ebe77081` (T15 `7dc3931`, `d832799`). Podem ser apagadas depois do push.

**Branches do lote 4 mantidas** (worktrees já removidos): `worktree-agent-a8b0beda57cb8fd8a` (T13 `fbe6e49`), `worktree-agent-a9c07146034cc2e5b` (T14 `02171ad`, `2141556`), `worktree-agent-ac3e08c5591dd8f2c` (T17 `19fffbd`, `b8a6a2d`), `worktree-agent-a8b65fd5bd32d3d20` (T20 `d971857`). Âncora: tag `onda2-lote4-base`. Podem ser apagadas depois do push.

**Branches de subagentes mantidas** (commits originais, worktrees já removidos): `worktree-agent-a163a15d22bad486c` (T04 `ede15fa`), `worktree-agent-a0eb46fb153b92ad1` (T08 `ebae29c`), `worktree-agent-a75a234272e616b06` (T09 `0393d28`), `worktree-agent-a7e2193df94ee7779` (T10 `b87b6a8`), `worktree-agent-ad126690e6a1b9133` (tentativa abandonada da T04, sem commits). Âncora do lote 3: tag `onda1-lote3-base` = `dfbe24e`. Podem ser apagadas depois do push.

## Pendências registradas nos lotes 2 e 3
- **T02 (catálogo):** `silero-vad-v5` entra com SHA por trust-on-first-use (igual ao `scripts/fetch-vad-assets.sh`); **Whisper ficou fora até a T17**, que o incluiu em 2026-12-15 com SHA-256 oficial (pendência resolvida).
- **T11:** os testes do `OsKeyringVault` (Keychain) ficam `#[ignore]`; já rodaram no hardware do mantenedor (ok).
- **T04:** o motor PDF não tem timeout nem limite de memória, e o Typst executa WASM de `plugin(bytes(...))` do próprio documento. Antes de ligar o PDF a conteúdo de usuário: emissor `DocumentIr` → Typst só com texto escapado (T13) e worker encerrável com timeout (T21). A 1ª chamada do `render_pdf` leva ~19–110 ms (parse das fontes, uma vez por processo).
- **T10:** vazamento de `SpeechAnalyzer` quando a finalização falha, fala vazia que pode virar `[erro N]`, `live_probe` que não mostra o backend e sem CLI para `install_locale_assets` (tudo na T22).
- **T09:** `regex`, `url` e `sha2` fora da tabela da RFC 07 §1 (estão na RFC 05 §8; desvio registrado). Sem `VTIMEZONE` fallback nem `sync_events`.
- **T08:** `CatchUpPolicy.grace` (padrão 5 min) é um desvio da RFC 04 §3.4.2. `ArtifactHashStore` em SQLite e o loop do scheduler ficam para a T14; **atenção à fronteira do core** (ver "Próximo" em `tarefas.md`).
- **Lote 4 (onda 2):** as pendências estão em [`tarefas.md`](docs/handoff/tarefas.md), "Onda 2". Decididas em 2026-12-15 (delegação do mantenedor): AGENTS.md §2 lista `kage-worker-stt` e o §3 ficou explícito (aplicados); o código do §3 (bloco no disco antes da análise, pânico do sink isolado) fica com a **T24**; contrato de `DurableJobQueue` e `ProviderFailure::Unavailable` com a **T25**; ciclo stt ↔ worker com a **T26**; `RichDoc` → `ir.rs` com a **T27**. A T24 e a T21 foram integradas em 2026-12-16; do §3 só falta o caso do sink lento (T28).
- **Lote 5 (onda 2):** pendências na seção "Lote 5" de [`tarefas.md`](docs/handoff/tarefas.md): sink lento (T28), CLI sem `analysis_disabled`, `Unavailable` ainda não usado pelo Ollama/404/Apple Speech, `waiter` bloqueante no router, `summaries.provider_used` vazio, idioma por segmento (decisão do mantenedor), código só-Linux da T21 sem compilar, flake de tempo real em `kage-core-audio`.
- **Agent tool:** cria worktrees a partir da `main`, **não** da branch do lote. Desde o merge do PR #1 (`6f5082a`, 2026-12-18) o `git merge --ff-only miyake-san/chore-rust-workspace-setup` falha (branches divergentes, árvores iguais); o passo 0, agora escrito no [briefing](docs/handoff/prompts/briefing-subagente.md), é `git switch -C <branch-do-worktree> <branch-atual>` (o worktree nasce limpo). O download de arquivos externos (fontes, crates.io API) é negado aos subagentes: quem precisa é o mantenedor.
- **`opt-level = 3` do Typst no perfil dev:** aplicado em 2026-12-15 para 9 crates (Cargo não aceita curinga em `[profile.dev.package.*]`). `emit_pdf` em debug: de 8,00 s para 0,61 s. Se o Typst trocar de crates numa atualização, revise a lista.

## Aguardando o mantenedor (agentes não fazem)

- **Testes em hardware/TCC** (mic, áudio do sistema, fala): o mantenedor roda e cola a saída. Pendentes:
  - ~~troca de saída de áudio durante a captura (§4.0)~~: ✅ validada em 2026-12-24 (sessão `5680cb95`); **Marco 0 fechado**;
  - ~~lote 9 (§2v)~~: ✅ rodado em 2026-12-28; a B (100 s) cobriu também a gravação longa da T38;
  - **T16, bleed gate** ([`como-testar.md` §2n](docs/handoff/como-testar.md)): sem fone, com vídeo tocando; calibra o `--bleed-ratio`. Melhor depois da T31 (hoje o gate ao vivo compara janelas deslocadas quando o sistema começa atrasado);
  - **T15, LLM real** (opcional, [`como-testar.md` §2o](docs/handoff/como-testar.md)): o 1º teste deu 503 do Gemini; repetir;
  - **T29:** ver um segmento `en-US` no canal remoto (`record --lang-remote en-US` com fala em inglês tocando);
  - **T19, logs** (§2s, opcional); **T13, `kage convert`** ([`como-testar.md` §2m](docs/handoff/como-testar.md)): conferir o PDF e o DOCX à mão.
  - **T10 validada (2026-12-18):** decidir se o `SequentialRecognizer` pode virar paralelo continua fora da onda 2.
- **Decisões em aberto:**
  - 4: identidade TCC das CLIs;
  - 1–3 da auditoria: `hud`, diarização em processo × worker, G2P do Kokoro (em [`validation-and-improvements.md`](docs/rfcs/validation-and-improvements.md) §5);
  - **onda 2:** decisões de lotes, `ArtifactHashStore`, `kage-mod-llm`, SHA do Whisper, RFC 08 §6 e pendências do lote 4 já tomadas em 2026-12-15 (ver [`tarefas.md`](docs/handoff/tarefas.md)). Para a T17 compilar o Whisper de verdade, o mantenedor precisa de `brew install cmake` (sem ele, a feature `whisper` fica desligada);
  - **lote 7 todo validado em hardware (2026-12-21)**; decisão futura: desligar por padrão a reconstrução do tap ocioso (ele volta sozinho);
  - **lote 8:** T38 ⏳ hardware (§2u: falta o `record` de 90 s). O `build.rs` (rpath do Swift) cobre bins e examples; o binário de **teste** do `macos-live` continua sem rpath;
  - **depois:** `kage summarize`, consumidor das filas, motor de workflows (RFC 08). Feitos no lote 8: `actions/cache` com Node 24 (confirma no CI após o push), `stream_notice` no CI Linux.
- **Push / PR para `main`:** só com aprovação explícita.
- **Codesign persistente** (`scripts/setup-macos-codesign.sh`): o mantenedor executa, na etapa 1 do §2x.

## Armadilhas que já pegaram agentes

- **App desktop:** fora do workspace; `cargo test --workspace` não o cobre. Use `just lint-desktop` e `just test-desktop`. Agentes nunca abrem o app (pede permissões e abre `~/Meetings`). Ele só compila com `apps/desktop/ui/dist` gerado: as duas receitas o geram; antes de um `cargo` direto, rode `just build-ui`.
- **Bundle:** `just build-macos` monta e `just test-bundle` prova sem instalar. Antes de instalado, ele usa o VAD de energia **de propósito** (a ONNX Runtime precisa ser do root). O `CS_ADHOC` não aparece no `csops(CS_OPS_STATUS)` do macOS 26, e uma imagem de disco montada pelo usuário pode ter arquivos "do root". No macOS, `current_exe` devolve o caminho do link.
- **Bash:** um comando por chamada, sem `&&` nem `;` (política da organização). Pipes são permitidos.
- **Blocos para o mantenedor colar:** sem comentários `#` (o zsh dele rejeita). Explique fora do bloco e lembre que o `export` só vale no mesmo terminal.
- **Apple Speech on-device:** só uma tarefa de reconhecimento por processo; uma segunda cancela a primeira (`erro 301`). Use `SequentialRecognizer`.
- **Arquivos sensíveis** (`.env*`, `*.pem`, `*.key`, `*.p12`, `secrets.*`, `credentials.json`…): nunca ler nem mostrar.
- **Fronteira do core:** `crates/core/*` nunca depende de `crates/modules/*`, Tauri ou UI. Só `kage-core-storage` usa `rusqlite`. Confira com `./scripts/verify-boundaries.sh`.
- **Índice SQLite:** não apague `index.sqlite*` para "reindexar". Frases de uma sessão ainda não finalizada existem só nele.
- **`git stash`** é compartilhado entre worktrees. Prefira um commit WIP temporário.

## Diário de iterações (mais novo no topo; mantenha as ~15 últimas)

| Data | Commit(s) | O que mudou | Quem |
|---|---|---|---|
| 2026-12-30 | merge `b038219` (PR #6); `1dd886f`; `ADR-0009` (`ba9043e`) | **Lotes 11 a 13 na `main`** (PR #6) e aceite essencial do app (§2x etapas 1–3). **`ADR-0009` aceita** (benchmark de TypeWhisper, VoiceInk, Voicebox, Humla e Anarlog: B1–B4 e gatilho Tauri v2 vs GPUI aprovados; C adiado pós-Marco 4; D rejeitado). Sync de docs pós-merge em `miyake-san/docs-sync-post-main`. | mantenedor + Antigravity |
| 2026-12-30 | push da `miyake-san/onda2-lote12`; T51 `f53dc5f`,`4f7774e`,`abed4b2`,`6d5f2d2`,`72ae2c9` (lote 13 integrado) | **App instalável:** `just build-macos` monta o `KageKoe.app` completo. A assinatura local precisa de uma exceção para a ONNX Runtime, limitada à biblioteca que só o administrador pode ter posto. Roteiro único de aceite no §2x. | Claude (orquestrador) |
| 2026-12-30 | T49 `c88f9e5`,`ac58307`,`755f448` (lote 12 integrado) | **Janela principal em React:** lista, busca, áudio com transcrição, notas com aviso de conflito e gravação. Ao sair, o app espera até 2 s pelas notas, sem atrasar a gravação. 2 rodadas de revisão. App nunca aberto. | Claude (orquestrador) |
| 2026-12-30 | push da `miyake-san/onda2-lote11` (CI verde, com o app no macOS); T50 `384af2e`,`7f95f43` | **Lote 12 aberto.** Legenda ao vivo no HUD: só aparece pelo menu, passa pelo porteiro e apaga o texto ao esconder e no fim da sessão. | Claude (orquestrador) |
| 2026-12-29 | T47 `823c65b`,`e7bd8b5`,`e260e46` (lote 11 integrado) | **Casca Tauri:** barra de menus, atalhos, janela com porteiro, saída segura (menu, `⌘Q`, `SIGTERM`), comandos e eventos para a interface. 2 rodadas de revisão. App nunca aberto. | Claude (orquestrador) |
| 2026-12-29 | push da `miyake-san/onda2-lote10`; T52 `34e4f4a`,`4c172c0`; T48 `e582e0c` | **Lote 11 aberto.** T52 integrada depois de 2 rodadas de revisão: trava de sessão em uso, mantida até o fim da conversão mesmo se quem chamou cancelar. T48: esconder tudo, HUD nativo vazio e observador de compartilhamento (heurística, sem calibração real). | Claude (orquestrador) |
| 2026-12-29 | T43 `805002e`,`5febf05`; T46 `b7ffc97`; T45 `e3ff19a`,`9ffdcde`,`bf3e426`,`afc506d`; T44 `7098781`,`c181900`,`7a5bbe3` (lote 10 integrado e consolidado) | **Lote 10 da onda 2: base do app.** Assinatura e instalação, configuração, detalhe e marcadores, ator de sessão. As revisões expuseram defeitos antigos, corrigidos: disco cheio sem aviso, transcrição travada prendendo o encerramento, índice desatualizado depois de uma falha. Tarefa nova T52. | Claude (orquestrador) |
| 2026-12-28 | (docs) | **Lote 9 validado em hardware** (três gravações com o WH-1000XM5, 0 frames descartados): mic e saída seguem o dispositivo padrão nos dois sentidos e quando o fone é desligado. Push da branch, lote 10 e HUD nativo aprovados pelo mantenedor. | Claude (orquestrador) |
| 2026-12-24 | T41 `6e5b725`; T42 `2e74039`; T40 `a48a83b`,`93d1728` (lote 9 integrado e consolidado); plano `411b968` | **Lote 9 da onda 2**, aprovado pelo mantenedor: mic segue a entrada padrão, VAD de energia com som contínuo (conferido na cópia da `479bb2df`: cobertura até o fim) e aviso de sistema zerado. Revisor independente na T42 (sem achados importantes) e na T40 (2 rodadas, 2 importantes corrigidos). **Plano do app** em `plano-app.md` (T43–T51). | Claude (orquestrador) |
| 2026-12-24 | merge `36a0ba0` (PR #3); (docs) | **Lotes 6 a 8 na `main`**, alertas #1 e #2 do Dependabot fechados, `build.rs` com rpath em bins e examples (`e8e8cb3`). Hardware: VAD de energia para de detectar com som contínuo (T41), sem aviso quando o sistema zera (T42), troca de entrada ignorada (T40). **Decisão do mantenedor:** gravar a entrada e a saída padrão do sistema, headset incluído. **Marco 0 fechado:** §4.0 validado na sessão `5680cb95`. | Claude (orquestrador) |
| 2026-12-21 | fix `f0c3630`; T38 `6c2bf6a`,`d08af45`; T37 `da62338`; T39 `cec2ebd`; T35 `f50596c` (lote 8 integrado e consolidado) | **Lote 8 da onda 2**, aprovado pelo mantenedor (D para o `zip`, `serde-saphyr` para o YAML). Triagem do Dependabot: 12 alertas em 3 crates; 10 do `zip` dispensados (só leitura/extração, `docx-rs` exige `zip ^8.6.0`), `serde_yml`/`libyml` trocados (T35). Pendências dos lotes 6 e 7 fechadas (T37, T38, T39). Revisor independente na T38 em 2 rodadas (1 importante corrigido). `fix(storage)` do fsync do diretório commitado por pedido do mantenedor. `build.rs` (rpath Swift) segue de fora. | Claude (orquestrador) |
| 2026-12-21 | push `d84c5bf..1abb4c1`; (docs) | **Push do lote 7 aprovado.** Hardware (§2t): **T31 validada** (horários ao vivo do sistema iguais aos do arquivo; antes 8,96 s de diferença) e **T34 validada**. **T32 validada** (ao vivo e pelo Whisper com o release recompilado). T33 validada nas duas rodadas (o tap ocioso volta sozinho, sem reconstrução); T29 viu `en-US` por segmento no canal remoto. | Claude (orquestrador) |
| 2026-12-20 | T32 `167d82b`, T34 `b6a9069`, T33 `263609b`, T31 `8f08168`,`a9b5d24` (lote 7 integrado e consolidado) | **Lote 7, correções do hardware de 2026-12-18**, aprovado pelo mantenedor: linha do tempo da análise e do arquivo (T31; silêncio em dobro confirmado pelo teste antigo: WAV 20,5 s para 16 s), finais sem fala (T32), watchdog do tap ocioso (T33), `speech status` pede permissão (T34). Revisor independente na T31: 1 bloqueante + 1 importante, corrigidos pelo subagente. Os worktrees passaram a nascer do merge do PR #1; passo 0 trocado para `git switch -C`. Push do `como-testar.md` aprovado e feito (`d84c5bf`). | Claude (orquestrador) |
| 2026-12-18 | push `1c06611..2db8258`; (docs) | **Push do lote 6 aprovado; CI verde pela 1ª vez.** Hardware do mantenedor (§2o a §2r): T10, T17, T18, T22, T23 e T29 validadas; T20, T21 e T30 confirmadas pelo CI. Achados viram o lote 7 proposto: T31 (timestamps ao vivo da trilha atrasada, 8,96 s), T32 (final `"."`), T33 (watchdog do tap ocioso), T34 (`speech status` sem permissão). Gemini 503 no §2o (provedor). | Claude (orquestrador) |
| 2026-12-15 | T14 `0e156b9`,`a264fa1`; T17 `4a57e1e`,`9bff4df`; T13 `3130b37`; T20 `3b31d09` (lote 4 integrado e consolidado) | **Lote 4 da onda 2**: filas SQLite e `ArtifactHashStore` no bus (T14); `kage-worker-stt` e Whisper isolado (T17, ⏳ hardware, feature `whisper` nunca compilada); emissor Typst/DOCX e `kage convert` (T13); CI e diagramas (T20, ⏳). Revisores independentes em T13, T14 e T17: nenhum bloqueante; os achados importantes que cabiam na área de cada tarefa foram corrigidos por devolução ao subagente, e o restante (contrato do router, IR, ciclo de crates) ficou registrado como pendência. Decisões do mantenedor registradas: RFC 08 A2, trait no bus, `kage-mod-llm`, SHA-256 do Whisper. | Claude (orquestrador) |
| 2026-12-15 | `60b93c6` | **Pendências do lote 4 decididas por delegação:** AGENTS.md §2 (`kage-worker-stt`) e §3 (garantia explícita) editados; `opt-level = 3` do Typst aplicado (`emit_pdf` debug 8,00 s → 0,61 s); tarefas novas T24 (anti-perda no `ingest.rs`), T25 (contrato da fila + `ProviderFailure::Unavailable`), T26 (`kage-worker-protocol`) e T27 (`RichDoc` → `ir.rs`). Registro na RFC 07 §6.1.1. | Claude (orquestrador) |
| 2026-12-16 | T25 `02a248e`,`47b8a81`; T24 `7429b0d`,`e726186`; T16 `825d7dd`; T21 `09d4f0d`,`c477116`; T15 `ec6e820`,`8808428` (lote 5 integrado e consolidado) | **Lote 5 da onda 2**: contrato da fila com fencing e `Unavailable` (T25); disco antes da análise e pânico isolado (T24); bleed gate e idioma por canal (T16, ⏳ hardware); PDF num worker com timeout e limite de memória (T21, ⏳ CI Linux); `kage-mod-llm` e resumo persistido (T15). Revisores em T24, T25, T21 e T15, sem bloqueantes; ajustes devolvidos aos subagentes antes da integração. Sessão interrompida uma vez por limite de uso; os 3 agentes retomaram de onde pararam. Tarefa nova T28 (análise num thread próprio). Push aprovado pelo mantenedor. | Claude (orquestrador) |
| 2026-12-16 | 6a: T30 `7795dde`, T29 `c9d9785`,`d4a4ce9`, T27 `96e38b9`, T19 `db4e9ec`,`3dff339`; 6b: T26 `7981475`, T18 `0e4c45b`, T22 `a0aa7e5`; 6c: T28 `675acd6`, T23 `3dcb5e0` (lote 6 integrado e consolidado) | **Lote 6 da onda 2**, em 3 sublotes sequenciais por causa dos arquivos compartilhados da CLI. Pedido do mantenedor: campo `language` (T29). O 1º run do CI falhou no checkout (repositório SHA-256): T30 criada. Exceções de área concedidas pelo orquestrador: T29 (`record.rs`, omissão da ficha) e T19 (helpers de teste do `kage`). Conflito de adição no `main.rs` (T18 × T22) resolvido pelo orquestrador. Sessão interrompida uma vez por limite de uso; T28 e T23 retomadas. Sem revisores independentes neste lote. Push do lote 6 ainda não aprovado. | Claude (orquestrador) |
| 2026-12-11 | T08 `d8aa0a7`, T09 `6730118`, T10 `ec695f4`, fontes `21d2aa3`, T04 `7558884`, limites `293a78a` (lote 3 integrado e consolidado) | **Lote 3 da onda 1 (último)**: scheduler, calendário, `SpeechAnalyzer` (⏳ hardware) e motor PDF Typst isolado. **Onda 1 concluída** (12 de 12). T04 passou por 3 tentativas (base errada do worktree; subagente sem rede para as fontes; fontes baixadas pelo mantenedor); T10 e T04 passaram por revisor independente (sem bloqueantes). Disco: liberados ~66 GiB (Lixeira e caches) antes de disparar. | Claude (orquestrador) |
| 2026-12-11 | T02 `7589539`, T03 `7698236`, T07 `c3af296`, T11 `cf35352` (lote 2 integrado e consolidado) + fix `2d3b5be` | **Lote 2 da onda 1** concluído e **validado em hardware** (Keychain T11 ok; `models download/verify silero-vad-v5` ok). Fix TOFU do silero (`2d3b5be`). Marco 0 a um item (§4.0 troca de saída) de fechar. | Claude (orquestrador) |
| 2026-12-11 | T01 `74402e0`, T06 `41cc8c9`, T05 `b09dccf`, T12 `762fbba` (lote 1 integrado e consolidado) | **Lote 1 da onda 1** concluído e **T01 validada em hardware**: `kage-core transcribe` retranscreveu o `audio.flac` de uma sessão real (18:19) numa sessão nova `completed` de 18 segmentos achável por `search` — teor coincide com o `transcript.txt` original. storage v2 (busca 37,4 µs, fecha item do Marco 0), router resiliente e RFC 08. | Claude (orquestrador) |
| 2026-12-11 | (docs) | Criados `MEMORY.md`, `definition-of-done.md`, `tarefas.md` (onda 1: T01–T12) e `prompt-paralelo.md`; protocolo de iteração no `AGENTS.md` | Claude |
| 2026-12-11 | `30b151c` | Sessão recuperada de crash passa a ter a duração do áudio salvo, não a hora do `doctor`. Hardware: rodada 12 (legenda ao vivo, 14 de 14) e rodada 13 (`SIGKILL` + `doctor`, 49,184 s) | Antigravity + Claude |
| 2026-12-10 | `31a75b0` | Docs sincronizados (handoff, RFC 07, auditoria) | Antigravity |
| 2026-12-10 | `571f040` | STT "ao vivo quando livre" com legendas parciais | Claude |
| 2026-12-10 | `aa924ce` | Corte das falas de reunião em 10 s (antes 25 s) | Claude |
| 2026-12-10 | `da22b8b`, `abfee12`, `9ed9c75` | Silero: baixar a dylib certa (não o dSYM); trecho da busca em uma linha; Silero validado | Claude |
| 2026-12-10 | `8946d31` … | `kage-core record` + orquestrador `recording` (rodada 10 em hardware) | Claude |
