# MEMORY.md: estado vivo do kage-koe

> **Todo agente (Claude, Codex, Antigravity…) começa por aqui e termina atualizando este arquivo.**
> Ele diz **onde estamos, o que está em andamento e por onde começar**. O detalhe fica nos documentos linkados abaixo; aqui fica só o essencial, curto.
>
> **Regra de atualização:** ao fim de **cada iteração** (uma tarefa, uma fatia, uma rodada de testes em hardware), atualize **Estado atual**, **Em andamento** e acrescente uma linha no **Diário** (a mais nova no topo).
> **Em execução paralela** (vários subagentes), **só o orquestrador edita este arquivo**. Os subagentes devolvem as informações no relatório final (ver [DoD §4](docs/handoff/definition-of-done.md#4-relatório-final-obrigatório)).

---

## Estado atual (2026-12-11)

- **Branch:** `miyake-san/chore-rust-workspace-setup` · **lote 2. **último commit de integração:**`e7087f1` (T07) + consolidação a seguir · **`origin`:** `58405b8..28e86ba` já enviado (o push só acontece com aprovação explícita).
- **Lote 1 (T01/T06/T05/T12) e Lote 2 (T02/T03/T07/T11) da onda 1 concluídos e integrados, checagens verdes.** O que o lote 2 trouxe:
  - **T02 `kage-core models`** — `ModelManager`/`HttpModelManager` (`kage-core-stt`, feature `model-download`): download resumível (Range), SHA-256 e swap atômico; CLI `models list|download|verify|remove`. Catálogo: `silero-vad-v5` (SHA via TOFU do fetch script); **Whisper fora (pendência: fixar SHA-256 oficial)**.
  - **T03 conversor** — `kage-mod-converter`: `DocumentIr` (comrak GFM) → HTML sanitizado / TXT / SRT / VTT; PDF/DOCX devolvem “ainda não suportado” (T04, lote 3).
  - **T07 summarizer** — `kage-mod-summarizer`: fusão (notas > transcrição > metadados), templates MiniJinja *strict*+frontmatter YAML, map-reduce determinístico e anti-injeção de prompt; `LlmClient` injetado (mock).
  - **T11 SecretVault** — `kage-core-storage/src/vault/`: `PortableAgeVault` (age+passphrase, escrita atômica, `secrets.vault.age`) + `OsKeyringVault` (keyring v3); fábrica por modo. Testes de Keychain ficam `#[ignore]` (o mantenedor roda).
  - **Marco 0:** com a **busca medida (37 µs)**, `transcribe` (T01) validado e `models` (T02) integrado, **só falta a troca de saída de áudio (§4.0)** para fechar o Marco 0.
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
| T04 | 🔵 branch `worktree-agent-a163a15d22bad486c` · `/Volumes/miyake-san-data/projects/kage-koe/.claude/worktrees/agent-a163a15d22bad486c` | 2026-12-11 | 3ª tentativa. 1ª: base errada; 2ª: sem acesso de rede para as fontes (⛔). Fontes baixadas pelo mantenedor e commitadas em `21d2aa3`. `typst =0.15.1`. Sandbox do Typst é crítica (revisor antes de integrar). |
| T08 | ✅ integrada `d8aa0a7` · branch `worktree-agent-a0eb46fb153b92ad1` (commit `ebae29c`) | 2026-12-11 | Sem divergência com a RFC 08; ver desvio da RFC 04 §3.4.2 (`grace`). |
| T09 | ✅ integrada `6730118` · branch `worktree-agent-a75a234272e616b06` (commit `0393d28`) | 2026-12-11 | Dependências `regex`/`url` fora da tabela da RFC 07 §1 (estão na RFC 05 §8): desvio a registrar. |
| T10 | ⏳ integrada `ec695f4` · branch `worktree-agent-a7e2193df94ee7779` (commit `b87b6a8`) | 2026-12-11 | Revisor: sem bloqueantes (ABI v2, fallback, sem download implícito). Pendente: validação em hardware do analyzer. |

Ordem de integração do lote 3: T04, T08, T09, T10 (T08 e T09 já entraram, por serem independentes). Âncora: tag `onda1-lote3-base` = `dfbe24e`. **Atenção:** o Agent tool cria worktrees a partir da `main` do checkout principal (`e11ad09`), não da branch do lote; cada subagente precisa de `git merge --ff-only miyake-san/chore-rust-workspace-setup` antes de editar. Os `target/` ficam em `/Volumes/miyake-san-data` (801 GiB livres).

## Pendências registradas no lote 2
- **T02 (catálogo):** `silero-vad-v5` entra com SHA por trust-on-first-use (igual ao `scripts/fetch-vad-assets.sh`); **Whisper fica FORA** do catálogo até haver uma SHA-256 de fonte oficial verificável (o mantenedor decide/fixa).
- **T11:** os testes do `OsKeyringVault` (Keychain) ficam `#[ignore]` — pedem permissão; o mantenedor roda (roteiro em `como-testar.md`).
- **T03:** PDF/Typst e DOCX ficam para a **T04** (lote 3), que estende o `kage-mod-converter`.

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
| 2026-12-11 | T02 `7589539`, T03 `7698236`, T07 `c3af296`, T11 `cf35352` (lote 2 integrado e consolidado) + fix `2d3b5be` | **Lote 2 da onda 1** concluído e **validado em hardware** (Keychain T11 ok; `models download/verify silero-vad-v5` ok). Fix TOFU do silero (`2d3b5be`). Marco 0 a um item (§4.0 troca de saída) de fechar. | Claude (orquestrador) |
| 2026-12-11 | T01 `74402e0`, T06 `41cc8c9`, T05 `b09dccf`, T12 `762fbba` (lote 1 integrado e consolidado) | **Lote 1 da onda 1** concluído e **T01 validada em hardware**: `kage-core transcribe` retranscreveu o `audio.flac` de uma sessão real (18:19) numa sessão nova `completed` de 18 segmentos achável por `search` — teor coincide com o `transcript.txt` original. storage v2 (busca 37,4 µs, fecha item do Marco 0), router resiliente e RFC 08. | Claude (orquestrador) |
| 2026-12-11 | (docs) | Criados `MEMORY.md`, `definition-of-done.md`, `tarefas.md` (onda 1: T01–T12) e `prompt-paralelo.md`; protocolo de iteração no `AGENTS.md` | Claude |
| 2026-12-11 | `30b151c` | Sessão recuperada de crash passa a ter a duração do áudio salvo, não a hora do `doctor`. Hardware: rodada 12 (legenda ao vivo, 14 de 14) e rodada 13 (`SIGKILL` + `doctor`, 49,184 s) | Antigravity + Claude |
| 2026-12-10 | `31a75b0` | Docs sincronizados (handoff, RFC 07, auditoria) | Antigravity |
| 2026-12-10 | `571f040` | STT "ao vivo quando livre" com legendas parciais | Claude |
| 2026-12-10 | `aa924ce` | Corte das falas de reunião em 10 s (antes 25 s) | Claude |
| 2026-12-10 | `da22b8b`, `abfee12`, `9ed9c75` | Silero: baixar a dylib certa (não o dSYM); trecho da busca em uma linha; Silero validado | Claude |
| 2026-12-10 | `8946d31` … | `kage-core record` + orquestrador `recording` (rodada 10 em hardware) | Claude |
