# Diagrama 3: filas de jobs (`pipeline_jobs` e `router_jobs`), outbox, retry e dead-letter

> Estado verificado em **2026-12-15**, sobre o commit `c2f35dc`. O que não existe no código aparece marcado **(planejado)**.
> Resumo honesto: as **tabelas, as portas e os estados existem e têm testes**; o que **ainda não existe** é qualquer laço consumidor que chame `claim` em produção e a implementação SQLite do `DurableJobQueue`.

## Fontes (lidas, não de memória)

| Trecho | Arquivo |
|---|---|
| Esquema das duas filas (colunas, `CHECK`, índices) | `crates/core/kage-core-storage/migrations/core_storage/0002_router_pipeline_summaries.sql` |
| Fila outbox: `enqueue`, `claim`, `complete`, `fail_retryable` | `crates/core/kage-core-storage/src/pipeline_jobs.rs` |
| Outbox na finalização da sessão e requeue de leases vencidos | `crates/core/kage-core-storage/src/session_store.rs` (`finalize_inner`, `enqueue_summarize_outbox`, `requeue_stale_jobs`, `recover_on_startup`) |
| Porta `DurableJobQueue`, estados e implementação em memória | `crates/core/kage-core-router/src/queue.rs` |
| Retry, failover, circuit breaker e enfileiramento ao esgotar provedores | `crates/core/kage-core-router/src/resilient.rs` e `lib.rs` |
| Decisões (RFC 07 §3.3, RFC 02 §6 e §7.1) | `docs/rfcs/07-master-blueprint.md`, `docs/rfcs/02-stt-diarization-router.md` |

## 1. Visão geral: quem escreve, quem lê

```mermaid
flowchart LR
    subgraph PROD["Produtores"]
        fin["SqliteSessionStore.finalize_session<br/>(status completed)"]
        rtr["ResilientRouter.execute<br/>todos os provedores falharam<br/>e policy.durable = true"]
    end

    subgraph STORE["kage-core-storage (SQLite, escritor unico)"]
        pj[("pipeline_jobs<br/>outbox pos-sessao")]
        rj[("router_jobs<br/>fila do Model Router<br/>tabela criada, sem escritor")]
    end

    mem["InMemoryJobQueue<br/>(kage-core-router)<br/>so testes e prototipos"]

    subgraph CONS["Consumidores"]
        pc["laco que chama<br/>SqlitePipelineJobQueue.claim<br/>planejado: nao existe"]
        rc["laco que chama<br/>DurableJobQueue.claim_due_jobs<br/>planejado: nao existe"]
    end

    sq["SqliteRouterJobQueue<br/>impl de DurableJobQueue<br/>planejado: T14, em andamento"]

    fin -->|"mesma transacao da sessao<br/>dedupe_key summarize:id"| pj
    rtr -->|"DurableJobQueue.enqueue"| mem
    rtr -.->|"planejado"| sq
    sq -.->|"planejado"| rj
    pj -.->|"planejado"| pc
    rj -.->|"planejado"| rc
```

| Fato | Evidência |
|---|---|
| O único produtor real de `pipeline_jobs` hoje é a outbox `summarize_session`. | `enqueue_summarize_outbox` é a única chamada de produção; o `CHECK` da tabela aceita também `stt_reprocess`, `diarize_session`, `embed_session` e `convert_artifact` (sem produtor). |
| Nenhum código de produção chama `claim`. | `grep` de `.claim(`, `claim_due_jobs`, `SqlitePipelineJobQueue` mostra uso só dentro dos próprios módulos e de testes. |
| `router_jobs` existe no banco, mas ninguém escreve nela. | A migração 0002 cria a tabela; o comentário do SQL diz que o `SqliteRouterJobQueue` fica para a onda 2. `requeue_stale_jobs` já a trata. |
| O `ResilientRouter` não é usado pelo `record`/`transcribe` atuais. | `grep` de `ResilientRouter` fora de `kage-core-router`: nenhum resultado. O Apple Speech não passa pelo roteador. |

## 2. `pipeline_jobs`: outbox pós-sessão

```mermaid
stateDiagram-v2
    [*] --> pending : enqueue (idempotente por dedupe_key)
    pending --> running : claim (lease de 5 min)
    failed_retryable --> running : claim, se next_attempt_at_ms ja venceu
    running --> succeeded : complete
    running --> failed_retryable : fail_retryable (attempts + 1 menor que max_attempts)
    running --> dead_letter : fail_retryable (attempts + 1 maior ou igual a max_attempts)
    running --> pending : requeue_stale_jobs (lease vencido)
    succeeded --> [*]
    dead_letter --> [*]
```

Regras verificadas em `pipeline_jobs.rs` e `session_store.rs`:

- **Outbox.** `finalize_inner` roda `INSERT INTO pipeline_jobs ... ON CONFLICT(dedupe_key) DO NOTHING` **dentro da mesma transação** que grava a sessão. Só acontece quando o status final é `completed`: sessões `recovered` não geram resumo. Chave: `summarize:<session_id>`; `max_attempts = 5`; `priority = 100`. Teste: `finalize_enqueues_summarize_outbox_on_same_transaction`.
- **Idempotência.** `enqueue` com a mesma `dedupe_key` não duplica (`DO NOTHING`).
- **Claim.** Um único `UPDATE ... RETURNING` dentro de uma transação pega até `limit` jobs `pending` ou `failed_retryable` com `next_attempt_at_ms <= agora`, por `priority` crescente e depois `next_attempt_at_ms`. Marca `running`, `locked_by = claim-<uuid>` e `locked_until_ms = agora + 300.000`. Testes: `enqueue_claim_complete_roundtrip`, `claim_leases_only_once`.
- **Complete.** Só vale para job em `running`; caso contrário devolve erro.
- **Retry com backoff.** `fail_retryable` incrementa `attempts`; enquanto `attempts < max_attempts` (5), reagenda em `1 s * 2^attempts` mais jitter abaixo de 250 ms (2 s, 4 s, 8 s, 16 s). Na 5ª falha o job vai para `dead_letter`. Testes: `fail_retryable_backs_off_and_dead_letters_after_max`, `failed_retryable_only_claims_after_next_attempt`.
- **Dead-letter é terminal.** Não há API de reprocessamento manual no código atual (candidato a trabalho futuro).
- **Lease vencido.** O `claim` **não** pega jobs `running`. Quem devolve um job preso a `pending` é `requeue_stale_jobs`, chamado por `recover_on_startup` (hoje, via `kage-core doctor`). Teste: `recover_requeues_jobs_with_expired_lease`. Sem um laço que o chame periodicamente, um job `running` de um processo morto só volta à fila quando o `doctor` (ou a abertura do app, planejado) rodar.

## 3. `router_jobs` e a porta `DurableJobQueue`

```mermaid
stateDiagram-v2
    [*] --> Pending : enqueue (idempotente por idempotency_key)
    Pending --> InProgress : claim_due_jobs (attempts + 1, lease)
    RetryScheduled --> InProgress : claim_due_jobs, se next_attempt_at_ms ja venceu
    InProgress --> Completed : mark_completed
    InProgress --> RetryScheduled : schedule_retry (novo next_attempt_at_ms)
    InProgress --> DeadLetter : mark_dead_letter
    InProgress --> Pending : requeue_stale_jobs (lease vencido, no SQL)
    Completed --> [*]
    DeadLetter --> [*]
```

- A porta (`DurableJobQueue`) tem cinco métodos: `enqueue`, `claim_due_jobs`, `mark_completed`, `schedule_retry`, `mark_dead_letter`. Só existe a implementação **em memória** (`InMemoryJobQueue`, testes `enqueue_is_idempotent_by_key`, `claim_moves_due_jobs_to_in_progress_and_marks_completed`, `retry_then_dead_letter`).
- **Quem decide retry ou dead-letter não existe ainda.** O `ResilientRouter` só chama `enqueue`; ninguém chama `schedule_retry` nem `mark_dead_letter` em produção. A política de tentativas da fila (backoff entre tentativas duráveis) é **planejada**.
- **Divergência a conhecer:** a tabela `router_jobs` tem `max_attempts DEFAULT 12`, mas o `ResilientRouter` cria o job com `max_attempts = 5`. A chave de idempotência gerada é `exec-<epoch_ms>`.
- A porta mora em `kage-core-router`, que **não** depende de `rusqlite`. A implementação SQLite (`SqliteRouterJobQueue`) deve morar em `kage-core-storage`, para manter `rusqlite` só ali (RFC 07 §1.2.1).

## 4. O que acontece antes de um job ir para a fila: retry, failover e circuit breaker

`ResilientRouter::execute` esgota estas camadas **antes** de enfileirar:

```mermaid
flowchart TB
    inicio["execute(request, policy)"]
    sel["select_candidates:<br/>AirGappedLocalOnly remove provedores remotos<br/>(nunca chegam a execute)"]
    none{"algum candidato?"}
    lp["para cada tentativa (max_retries + 1, padrao 3)<br/>para cada candidato, na ordem da politica"]
    cb{"circuit breaker<br/>try_acquire"}
    pula["circuito aberto: pula o candidato"]
    chamada["provider.execute"]
    sucesso["sucesso: permit.success, devolve Res"]
    falha["falha: permit.failure registra no breaker"]
    ra["429 com Retry-After:<br/>espera inline ate 1500 ms"]
    fo{"should_failover?<br/>(tudo, exceto InvalidRequest)"}
    nr["InvalidRequest:<br/>NonRetryable, sem failover"]
    back["fim das candidatas: backoff<br/>250 ms * 2^tentativa, teto 4 s, mais jitter"]
    ex["exhaust"]
    dur{"policy.durable?"}
    q["enqueue na DurableJobQueue:<br/>AllProvidersExhaustedQueued com job_id"]
    nq["durable sem fila configurada:<br/>ExhaustedAndQueueFailed"]
    nd["nao durable:<br/>NonRetryable com o ultimo erro"]

    inicio --> sel --> none
    none -->|"nao"| ex
    none -->|"sim"| lp --> cb
    cb -->|"aberto"| pula --> lp
    cb -->|"permitido"| chamada
    chamada -->|"Ok"| sucesso
    chamada -->|"Err"| falha --> ra --> fo
    fo -->|"sim: proximo candidato"| lp
    fo -->|"nao"| nr
    lp -->|"fim de uma tentativa e ainda ha outra"| back --> lp
    lp -->|"tentativas esgotadas"| ex
    ex --> dur
    dur -->|"sim, com fila"| q
    dur -->|"sim, sem fila"| nq
    dur -->|"nao"| nd
```

Circuit breaker por provedor (`kage-core-router/src/lib.rs`, valores padrão da RFC 02 §6.4):

```mermaid
stateDiagram-v2
    [*] --> Closed
    Closed --> Open : 3 falhas transitorias seguidas (cooldown 120 s)
    Closed --> Open : 401 ou 403 (cooldown 600 s)
    Closed --> Open : 402 (cooldown 1800 s)
    Closed --> Open : 429 (Retry-After ou 60 s, teto 3600 s)
    Open --> HalfOpen : cooldown expirou
    HalfOpen --> Closed : sonda unica teve sucesso
    HalfOpen --> Open : sonda falhou (volta ao cooldown)
```

- Em `HalfOpen`, **uma única** chamada (a sonda) é permitida; as demais são puladas. A sonda é liberada por RAII se a future for cancelada.
- `InvalidRequest` (400) não conta contra a saúde do provedor.
- Testes: `fails_over_on_5xx_to_next_candidate`, `rate_limit_respects_retry_after_via_waiter`, `airgapped_filters_remote_providers_structurally`, `when_all_fail_and_durable_enqueues_job`, `non_durable_exhaustion_returns_first_error`, `invalid_request_does_not_failover`, `skips_open_circuit_and_fails_over`.

## Pendências visíveis neste diagrama (para quem for implementar)

1. `SqliteRouterJobQueue` em `kage-core-storage` (T14, em andamento no lote 4).
2. Um laço consumidor para `pipeline_jobs` e outro para `router_jobs` (nenhuma tarefa da onda 2 cobre isso explicitamente).
3. Política de retry/dead-letter da fila durável do router (hoje só existem os métodos da porta).
4. Reprocessamento manual de jobs em `dead_letter`.
5. Alinhar `max_attempts` entre o SQL (12) e o `ResilientRouter` (5).
