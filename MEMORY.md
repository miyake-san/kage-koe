# MEMORY.md: estado vivo do kage-koe

> **Todo agente (Claude, Codex, Antigravity…) começa por aqui e termina atualizando este arquivo.**
> Ele diz **onde estamos, o que está em andamento e por onde começar**. O detalhe fica nos documentos linkados abaixo; aqui fica só o essencial, curto.
>
> **Regra de atualização:** ao fim de **cada iteração** (uma tarefa, uma fatia, uma rodada de testes em hardware), atualize **Estado atual**, **Em andamento** e acrescente uma linha no **Diário** (a mais nova no topo).
> **Em execução paralela** (vários subagentes), **só o orquestrador edita este arquivo**. Os subagentes devolvem as informações no relatório final (ver [DoD §4](docs/handoff/definition-of-done.md#4-relatório-final-obrigatório)).

---

## Estado atual (2026-12-11)

- **Branch:** `miyake-san/chore-rust-workspace-setup` · **último commit de código:** `30b151c` · **`origin`:** `58405b8` (o push só acontece com aprovação explícita do mantenedor).
- **Marco 0, fatia 4, quase pronta.** O que está validado em hardware (MacBook Pro, macOS 26.6):
  - captura dual-track (mic + Process Tap), também com fone Bluetooth;
  - gravação à prova de crash, que vira FLAC verificado; `SIGKILL` + `doctor` recuperou ~100% do áudio;
  - VAD Silero v5 com corte de 10 s;
  - Apple Speech pt-BR "ao vivo quando livre": 14 de 14 falas ao vivo, 0 erros;
  - `kage-core record` / `status` / `sessions` / `search` / `doctor`.
- **O que falta para fechar o Marco 0** (critérios em [DoD §5](docs/handoff/definition-of-done.md#5-dod-do-marco-0-status)):
  - `kage-core transcribe` (T01);
  - `kage-core models` (T02);
  - medir a busca em menos de 1 ms (T06);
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
| T01 (transcribe) | orquestrador / `t01-transcribe` | 2026-12-11 | Worktree: `../kage-koe/wt-t01-transcribe`. Área: `crates/core/kage-core-cli` (transcription.rs, transcribe.rs, batch_transcribe.rs, lib.rs, main.rs). Skill: lang-rust. |
| T06 (storage v2 + busca) | orquestrador / `t06-storage-v2` | 2026-12-11 | Worktree: `../kage-koe/wt-t06-storage`. Área: `crates/core/kage-core-storage` (migrações v2, filas, summaries, update_summary, busca < 1 ms). Crítica: revisor antes de integrar. Skill: lang-rust. |
| T05 (router) | orquestrador / `t05-router` | 2026-12-11 | Worktree: `../kage-koe/wt-t05-router`. Área: `crates/core/kage-core-router` (ResilientRouter, AirGapped, DurableJobQueue). Skill: lang-rust. |
| T12 (RFC 08 Workflows) | orquestrador / `t12-rfc-08-workflows` | 2026-12-11 | Worktree: `../kage-koe/wt-t12-rfc08`. Área: `docs/rfcs/08-workflows.md`. Skill: create-rfc. Depende de: nada; é lida pela T08 (lote 3). |
| Ordem de integração | T06 → T05 → T01 → T12 | | Tarefas críticas com revisor: T06 e T01. Disco: apenas 14 GiB livres; todos os worktrees compartilham o `target/` da raiz, builds um por vez. |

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
| 2026-12-11 | (docs) | Criados `MEMORY.md`, `definition-of-done.md`, `tarefas.md` (onda 1: T01–T12) e `prompt-paralelo.md`; protocolo de iteração no `AGENTS.md` | Claude |
| 2026-12-11 | `30b151c` | Sessão recuperada de crash passa a ter a duração do áudio salvo, não a hora do `doctor`. Hardware: rodada 12 (legenda ao vivo, 14 de 14) e rodada 13 (`SIGKILL` + `doctor`, 49,184 s) | Antigravity + Claude |
| 2026-12-10 | `31a75b0` | Docs sincronizados (handoff, RFC 07, auditoria) | Antigravity |
| 2026-12-10 | `571f040` | STT "ao vivo quando livre" com legendas parciais | Claude |
| 2026-12-10 | `aa924ce` | Corte das falas de reunião em 10 s (antes 25 s) | Claude |
| 2026-12-10 | `da22b8b`, `abfee12`, `9ed9c75` | Silero: baixar a dylib certa (não o dSYM); trecho da busca em uma linha; Silero validado | Claude |
| 2026-12-10 | `8946d31` … | `kage-core record` + orquestrador `recording` (rodada 10 em hardware) | Claude |
