# Diagramas de arquitetura

Diagramas em [Mermaid](https://mermaid.js.org/) (o GitHub e o Obsidian renderizam direto nos `.md`). Cada um foi **conferido contra o código e os `Cargo.toml` reais** em 2026-12-15 (commit `3b31d09`) e lista os arquivos de onde saiu. O que existe só em RFC/ADR e ainda não foi implementado aparece marcado **(planejado)**.

| # | Diagrama | O que responde | Fontes principais |
|---|---|---|---|
| 1 | [Anéis e dependências entre as crates](01-aneis-e-dependencias.md) | Quem depende de quem? O Core ainda é independente do Anel Externo? Qual crate liga qual alvo Swift? | `Cargo.toml` (raiz e de cada crate), `native/macos-bridge/Package.swift`, `scripts/verify-boundaries.sh` |
| 2 | [Fluxo anti-perda do áudio](02-fluxo-anti-perda-audio.md) | Por onde o áudio passa entre a captura e o índice? O que sobra após um `SIGKILL`? Qual a janela de perda? | `kage-core-audio` (`ingest.rs`, `recorder.rs`, `ring.rs`), `kage-core-cli/src/recording.rs`, `kage-core-storage` (`session_store.rs`, `audio_codec.rs`, `recovery.rs`) |
| 3 | [Filas de jobs](03-filas-de-jobs.md) | Como funcionam `pipeline_jobs` e `router_jobs`: outbox, lease, retry, dead-letter, circuit breaker? E a memória de exportação `export_artifact_hashes`? O que ainda falta? | `kage-core-storage` (`pipeline_jobs.rs`, `router_jobs.rs`, `artifact_hashes.rs`, migrações 0002 e 0003), `kage-core-bus` (`artifact_store.rs`), `kage-core-router` (`queue.rs`, `resilient.rs`) |

## Divergências e lacunas que os diagramas deixaram visíveis

Foram encontradas ao conferir o código, não inventadas. Estão detalhadas dentro de cada diagrama.

1. **Ordem disco/STT (diagrama 2).** `AGENTS.md` §3 diz "persistir antes de qualquer chamada a STT". No laço de ingestão, a ordem exata por iteração é `route_disk`, `emit_analysis` (VAD e STT) e só então `write_interleaved`. A janela de perda é de até 1 s (flush) e o `fsync` é a cada 5 s. A regra está cumprida no sentido de "o áudio entra no `.part` no mesmo laço", não no de "byte em mídia antes de o STT vê-lo".
2. **Filas sem consumidor (diagrama 3).** Existem tabelas, portas, estados e as duas implementações SQLite (`SqlitePipelineJobQueue` e, desde a T14, `SqliteRouterJobQueue`), mas nenhum laço chama `claim`/`claim_due_jobs` em produção, e nada instancia o `SqliteRouterJobQueue` nem o `SqliteArtifactHashStore` fora dos testes (planejado).
3. **`max_attempts` (diagrama 3).** O SQL de `router_jobs` usa 12; o `ResilientRouter` cria jobs com 5.
4. **Roteador não usado (diagramas 1 e 3).** As crates que dependem de `kage-core-router` (agora incluindo `kage-core-storage`, que usa a porta `DurableJobQueue`) usam só `ProviderFailure` ou a porta; o `ResilientRouter` não está ligado ao `record` nem ao `transcribe`.
5. **Dependências declaradas e não usadas (diagrama 1).** 6 arestas em `kage-mod-scheduler`, `kage-mod-dictation`, `kage-mod-voice-studio` e `kage-mod-mcp` (o `cargo clippy` avisou `unused dependency` no commit `c2f35dc`; em `3b31d09` foi conferido por `grep` no código, sem rodar o clippy). São intenção de projeto, não acoplamento real; aparecem tracejadas.
6. **Lease vencido com regras diferentes (diagrama 3).** No `router_jobs`, o `claim_due_jobs` manda para `dead_letter` o job com lease vencido e tentativas esgotadas, mas o `requeue_stale_jobs` (via `kage-core doctor`) o devolve a `pending` sem olhar `attempts`. Também há limitações conhecidas do `SqliteRouterJobQueue`: duplo uso do `lease_until_ms`, `mark_*` sem *fencing* e chave `exec-{now_ms}` que pode colidir.
7. **`AGENTS.md` §2 desatualizado (diagrama 1).** A lista do Anel Interno não cita `kage-worker-stt` (T17), que está em `crates/core/` e no workspace.

## Como manter

- Mudou um `Cargo.toml` (dependência entre crates)? Atualize o diagrama 1 e rode `./scripts/verify-boundaries.sh`.
- Mudou o gravador, o worker de ingestão, `finalize_session` ou a recuperação? Atualize o diagrama 2.
- Mudou `pipeline_jobs`, `router_jobs`, `export_artifact_hashes` ou o roteador? Atualize o diagrama 3.
- Quando algo marcado "planejado" for implementado, troque a marca pelo nome do arquivo e do teste que o prova.
- Não há renderizador de Mermaid no CI. Ao editar, cole o bloco em <https://mermaid.live> ou abra o arquivo no GitHub/Obsidian para conferir a sintaxe.
