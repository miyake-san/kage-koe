# MEMORY.md: estado vivo do kage-koe

> **Todo agente (Claude, Codex, Antigravity…) começa por aqui e termina atualizando este arquivo.**
> Ele diz **onde estamos, o que está em andamento e por onde começar**. O detalhe fica nos documentos linkados abaixo; aqui fica só o essencial, curto.
>
> **Regra de atualização:** ao fim de **cada iteração** (uma tarefa, uma fatia, uma rodada de testes em hardware), atualize **Estado atual**, **Em andamento** e acrescente uma linha no **Diário** (a mais nova no topo).
> **Em execução paralela** (vários subagentes), **só o orquestrador edita este arquivo**. Os subagentes devolvem as informações no relatório final (ver [DoD §4](docs/handoff/definition-of-done.md#4-relatório-final-obrigatório)).

---

## Estado atual (2026-12-11)

- **Branch:** `miyake-san/chore-rust-workspace-setup` · **último commit de código:** `6880c3a` (T01); HEAD `a8d15d4` com a consolidação do lote 1 · **`origin`:** `58405b8` (o push só acontece com aprovação explícita do mantenedor).
- **Lote 1 da onda 1 concluído (T01, T06, T05, T12), todos integrados com checagens verdes.** O que mudou desde o estado anterior:
  - **T01 `kage-core transcribe`** — `transcribe.rs`/`transcription.rs` OS-independente (decode .wav/.flac, split de canais, VAD/STT injetado). Cria sessão `completed` (FLAC + transcripts). **✅ Validada em hardware 2026-12-11** (§2g: retranscrição do `audio.flac` 18:19 → sessão `18-24_ret2`, 18 segmentos, teor coincidente).
  - **T06 storage v2** — migração `core_storage` v2 (router_jobs/pipeline_jobs/summaries), `PipelineJobQueue`, outbox `summarize_session` em `finalize_session`, `update_summary`, requeue de stale jobs, e **benchmark da busca**: mediana `37,4 µs` em --release (1.000 sessões × 50 segmentos) — fecha o item "busca < 1 ms" do Marco 0.
  - **T05 router** — `RoutedProvider` + `ResilientRouter::execute` (retry/backoff+jitter, `Retry-After`, failover), `AirGappedLocalOnly` estrutural, `DurableJobQueue` + `InMemoryJobQueue`, `select_streaming`.
  - **T12 RFC 08 — Workflows** — `docs/rfcs/08-workflows.md` (gatilhos + passos encadeados via `pipeline_jobs`), lida pela T08 (lote 3).
- **Marco 0, fatia 4, quase pronta.** (O que já estava validado em hardware: captura dual-track à prova de crash → FLAC, Silero v5, Apple Speech ao vivo 14/14, `record`/`doctor`).
- **O que falta para fechar o Marco 0** (critérios em [DoD §5](docs/handoff/definition-of-done.md#5-dod-do-marco-0-status)):
  - validar **Apple Speech real do `transcribe`** em hardware (§2g; a T01 está pronta);
  - `kage-core models` (T02, lote 2);
  - troca de saída de áudio durante a captura (§4.0, em hardware, feita pelo mantenedor).

## Por onde começar

1. Leia [`docs/handoff/definition-of-done.md`](docs/handoff/definition-of-done.md): o que conta como "pronto" e **quando parar**.
2. Pegue uma tarefa ⬜ em [`docs/handoff/tarefas.md`](docs/handoff/tarefas.md). Cada uma tem área de arquivos, leitura obrigatória e critérios de aceite.
3. Para o contexto completo: [`docs/handoff/marcos-0-4.md`](docs/handoff/marcos-0-4.md) (handoff: regras, armadilhas, histórico de hardware) e [RFC 07 §5](docs/rfcs/07-master-blueprint.md#5-roadmap-de-implementação-incremental-marcos-0-a-4) (roadmap canônico).
4. Rodar em hardware: [`docs/handoff/como-testar.md`](docs/handoff/como-testar.md).
5. Para rodar vários agentes em paralelo: [`docs/handoff/prompt-paralelo.md`](docs/handoff/prompt-paralelo.md) (3 lotes de 4, em sequência; cada lote parte do anterior já integrado).

## Em andamento

| Tarefa | Agente / branch | Desde | Observação |
|---|---|---|---|
| T02 (ModelManager/models) | 🔵 lote 2 · wt `../kage-koe/wt-t02-models` | 2026-12-11 | Lote 2, onda 1. Área: `kage-core-stt/src/models/`, `kage-core-cli/src/models.rs`, `main.rs` (variante Models). Crítica: revisor (SHA-256). Skill: lang-rust. |
| T03 (conversor HTML/TXT/SRT/VTT) | 🔵 lote 2 · wt `../kage-koe/wt-t03-converter` | 2026-12-11 | Lote 2, onda 1. Área: `crates/modules/kage-mod-converter/**` exceto `pdf/**`. Skill: lang-rust. |
| T07 (summarizer) | 🔵 lote 2 · wt `../kage-koe/wt-t07-summarizer` | 2026-12-11 | Lote 2, onda 1. Área: `crates/modules/kage-mod-summarizer/**`. Skill: lang-rust. |
| T11 (SecretVault) | 🔵 lote 2 · wt `../kage-koe/wt-t11-vault` | 2026-12-11 | Lote 2, onda 1. Área: `kage-core-storage/src/vault/**` (+ Cargo.toml/lib.rs). Crítica: revisor (segredo em claro; Debug/Display). Testes de Keychain `#[ignore]`. Skill: lang-rust. |
| Ordem de integração | T11 → T02 → T03 → T07 | | Críticas: T02 e T11. Disco 19 GiB: usarei um `CARGO_TARGET_DIR` compartilhado entre os worktrees do lote 2. |

## Aguardando o mantenedor (agentes não fazem)

- **Testes em hardware/TCC** (mic, áudio do sistema, fala): o mantenedor roda e cola a saída. Hoje está pendente a troca de saída de áudio durante a captura (§4.0).
- **Decisões em aberto:**
  - 4: identidade TCC das CLIs;
  - 1–3 da auditoria: `hud`, diarização em processo × worker, G2P do Kokoro (em [`validation-and-improvements.md`](docs/rfcs/validation-and-improvements.md) §5).
- **Push / PR para `main`:** só com aprovação explícita.
- **Codesign persistente** (`scripts/setup-macos-codesign.sh`): o mantenedor executa.

## Armadilhas que já pegaram agentes

- **Bash:** um comando por chamada, sem `&&` nem `;` (política da organização). Pipes são permitidos.
- **Blocos para o mantenedor colar:** sem comentários `#` (o zsh dele rejeita). Explique fora do bloco e lembre que o `export` só vale no mesmo terminal.
- **Apple Speech on-device:** só uma tarefa de reconhecimento por processo; uma segunda cancela a primeira (`erro 301`). Use `SequentialRecognizer`.
- **Arquivos sensíveis** (`.env*`, `*.pem`, `*.key`, `*.p12`, `secrets.*`, `credentials.json`…): nunca ler nem mostrar.
- **Fronteira do core:** `crates/core/*` nunca depende de `crates/modules/*`, Tauri ou UI. Só `kage-core-storage` usa `rusqlite`. Confira com `./scripts/verify-boundaries.sh`.
- **`git stash`** é compartilhado entre worktrees. Prefira um commit WIP temporário.

## Diário de iterações (mais novo no topo; mantenha as ~15 últimas)

| Data | Commit(s) | O que mudou | Quem |
|---|---|---|---|
| 2026-12-11 | T01 `74402e0`, T06 `41cc8c9`, T05 `b09dccf`, T12 `762fbba` (lote 1 integrado e consolidado) | **Lote 1 da onda 1** concluído e **T01 validada em hardware**: `kage-core transcribe` retranscreveu o `audio.flac` de uma sessão real (18:19) numa sessão nova `completed` de 18 segmentos achável por `search` — teor coincide com o `transcript.txt` original. storage v2 (busca 37,4 µs, fecha item do Marco 0), router resiliente e RFC 08. | Claude (orquestrador) |
| 2026-12-11 | (docs) | Criados `MEMORY.md`, `definition-of-done.md`, `tarefas.md` (onda 1: T01–T12) e `prompt-paralelo.md`; protocolo de iteração no `AGENTS.md` | Claude |
| 2026-12-11 | `30b151c` | Sessão recuperada de crash passa a ter a duração do áudio salvo, não a hora do `doctor`. Hardware: rodada 12 (legenda ao vivo, 14 de 14) e rodada 13 (`SIGKILL` + `doctor`, 49,184 s) | Antigravity + Claude |
| 2026-12-10 | `31a75b0` | Docs sincronizados (handoff, RFC 07, auditoria) | Antigravity |
| 2026-12-10 | `571f040` | STT "ao vivo quando livre" com legendas parciais | Claude |
| 2026-12-10 | `aa924ce` | Corte das falas de reunião em 10 s (antes 25 s) | Claude |
| 2026-12-10 | `da22b8b`, `abfee12`, `9ed9c75` | Silero: baixar a dylib certa (não o dSYM); trecho da busca em uma linha; Silero validado | Claude |
| 2026-12-10 | `8946d31` … | `kage-core record` + orquestrador `recording` (rodada 10 em hardware) | Claude |
