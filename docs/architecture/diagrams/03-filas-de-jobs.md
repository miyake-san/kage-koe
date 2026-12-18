# Diagrama 3: filas de jobs (`pipeline_jobs` e `router_jobs`), outbox, retry e dead-letter

> Estado verificado em **2026-12-15**, sobre o commit `3b31d09`. O que não existe no código aparece marcado **(planejado)**.
> Resumo honesto: as **tabelas, as portas, as duas implementações SQLite (`SqlitePipelineJobQueue` e, desde a T14, `SqliteRouterJobQueue`) e os estados existem e têm testes**; o que **ainda não existe** é qualquer laço consumidor que chame `claim`/`claim_due_jobs` em produção, e quem decida retry ou dead-letter da fila do router.

## Fontes (lidas, não de memória)

| Trecho | Arquivo |
|---|---|
| Esquema das duas filas (colunas, `CHECK`, índices) | `crates/core/kage-core-storage/migrations/core_storage/0002_router_pipeline_summaries.sql` |
| Fila outbox: `enqueue`, `claim`, `complete`, `fail_retryable` | `crates/core/kage-core-storage/src/pipeline_jobs.rs` |
| Fila durável do router em SQLite: `SqliteRouterJobQueue` (claim atômico, lease, dead-letter por lease esgotado) | `crates/core/kage-core-storage/src/router_jobs.rs` |
| Memória de exportação incremental: tabela `export_artifact_hashes` (migração `core_storage` v3) e `SqliteArtifactHashStore` | `crates/core/kage-core-storage/migrations/core_storage/0003_export_artifact_hashes.sql`, `crates/core/kage-core-storage/src/artifact_hashes.rs`, porta em `crates/core/kage-core-bus/src/artifact_store.rs` |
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
        rj[("router_jobs<br/>fila do Model Router")]
        sq["SqliteRouterJobQueue<br/>impl de DurableJobQueue<br/>(router_jobs.rs, T14)"]
        eah[("export_artifact_hashes<br/>SqliteArtifactHashStore<br/>(artifact_hashes.rs, T14)")]
    end

    mem["InMemoryJobQueue<br/>(kage-core-router)<br/>so testes e prototipos"]

    subgraph CONS["Consumidores"]
        pc["laco que chama<br/>SqlitePipelineJobQueue.claim<br/>planejado: nao existe"]
        rc["laco que chama<br/>DurableJobQueue.claim_due_jobs<br/>planejado: nao existe"]
        sch["agendador de exportacao<br/>(kage-mod-scheduler)<br/>so a porta ArtifactHashStore;<br/>injecao do armazem SQLite: planejado"]
    end

    fin -->|"mesma transacao da sessao<br/>dedupe_key summarize:id"| pj
    rtr -->|"DurableJobQueue.enqueue<br/>(hoje com a fila em memoria)"| mem
    rtr -.->|"planejado: injetar o SqliteRouterJobQueue"| sq
    sq -->|"enqueue, claim_due_jobs,<br/>mark_*, schedule_retry"| rj
    pj -.->|"planejado"| pc
    sq -.->|"planejado"| rc
    eah -.->|"planejado"| sch
```

| Fato | Evidência |
|---|---|
| O único produtor real de `pipeline_jobs` hoje é a outbox `summarize_session`. | `enqueue_summarize_outbox` é a única chamada de produção; o `CHECK` da tabela aceita também `stt_reprocess`, `diarize_session`, `embed_session` e `convert_artifact` (sem produtor). |
| Nenhum código de produção chama `claim` nem `claim_due_jobs`. | `grep` de `.claim(`, `claim_due_jobs`, `SqlitePipelineJobQueue`, `SqliteRouterJobQueue` e `SqliteArtifactHashStore` em `crates/` e `apps/`: só aparecem nos próprios módulos de `kage-core-storage`/`kage-core-router`/`kage-core-bus`, nos testes e num comentário de `hash_store.rs` do scheduler. |
| `router_jobs` agora tem implementação SQLite, mas nenhum produtor de produção a usa. | `SqliteRouterJobQueue` (T14) implementa os cinco métodos da porta e tem testes; ninguém a instancia fora dos testes. O `ResilientRouter` recebe a fila como `Option<Arc<dyn DurableJobQueue>>` injetada, e o único uso é com o `InMemoryJobQueue`, nos testes. O comentário no topo da migração 0002 ("fica para a onda 2") está desatualizado. |
| `export_artifact_hashes` existe (migração v3) e tem armazém SQLite, mas sem chamador de produção. | `SqliteArtifactHashStore` implementa `ArtifactHashStore` (porta síncrona, em `kage-core-bus`) via `Database::write_blocking`/`read_blocking`. O `kage-mod-scheduler` só conhece a porta e a versão em memória. A tabela **não** é uma fila (não tem estados nem lease): é o `UPSERT` do último hash exportado por `(job_id, session_id, artifact_kind, destination_fingerprint)`; `session_id` referencia `sessions(id)` com `ON DELETE CASCADE`, e `job_id` não referencia nada porque `export_jobs` ainda não existe. |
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
- **Lease vencido (`pipeline_jobs`).** Diferente do `router_jobs` (seção 3), o `claim` daqui **não** pega jobs `running`. Quem devolve um job preso a `pending` é `requeue_stale_jobs`, chamado por `recover_on_startup` (hoje, via `kage-core doctor`). Teste: `recover_requeues_jobs_with_expired_lease`. Sem um laço que o chame periodicamente, um job `running` de um processo morto só volta à fila quando o `doctor` (ou a abertura do app, planejado) rodar.

## 3. `router_jobs` e a porta `DurableJobQueue`

```mermaid
stateDiagram-v2
    [*] --> Pending : enqueue (idempotente por idempotency_key)
    Pending --> InProgress : claim_due_jobs (attempts + 1, lease)
    RetryScheduled --> InProgress : claim_due_jobs, se next_attempt_at_ms ja venceu
    InProgress --> InProgress : claim_due_jobs com lease vencido e attempts menor que max_attempts (reentrega, attempts + 1)
    InProgress --> DeadLetter : claim_due_jobs com lease vencido e attempts maior ou igual a max_attempts (last_error_msg lease expirado)
    InProgress --> Completed : mark_completed
    InProgress --> RetryScheduled : schedule_retry (novo next_attempt_at_ms)
    InProgress --> DeadLetter : mark_dead_letter
    InProgress --> Pending : requeue_stale_jobs (lease vencido, via kage-core doctor)
    Completed --> [*]
    DeadLetter --> [*]
```

- A porta (`DurableJobQueue`) tem cinco métodos: `enqueue`, `claim_due_jobs`, `mark_completed`, `schedule_retry`, `mark_dead_letter`. Existem **duas** implementações: `InMemoryJobQueue` (`kage-core-router/src/queue.rs`, testes e protótipos) e `SqliteRouterJobQueue` (`kage-core-storage/src/router_jobs.rs`, T14). Uma bateria de contrato roda contra as duas (`contrato_compartilhado_in_memory` e `contrato_compartilhado_sqlite`: idempotência e posse única, domínio e vencimento, ordem e limite, concluir, retry e dead-letter). A de lease só existe para o SQLite.
- A porta mora em `kage-core-router`, que **não** depende de `rusqlite`; a implementação SQLite mora em `kage-core-storage`, para manter `rusqlite` só ali (RFC 07 §1.2.1). Por isso `kage-core-storage` passou a depender de `kage-core-router` ([diagrama 1](01-aneis-e-dependencias.md)).
- **`enqueue`** é idempotente: `INSERT ... ON CONFLICT(idempotency_key) DO NOTHING` (a coluna é `UNIQUE`). Um segundo job com a mesma chave é descartado em silêncio. `session_id` é gravado como `NULL`.
- **Claim atômico.** `claim_due_jobs` roda dentro de uma transação no ator escritor único de `Database` e faz um único `UPDATE router_jobs ... WHERE id IN (SELECT ... LIMIT n) RETURNING`: seleção e posse acontecem juntas, sem janela para um segundo claim. Marca `in_progress`, grava o `lease_until_ms` recebido e soma 1 em `attempts`. Pega, no domínio pedido, jobs `pending`/`retry_scheduled` com `next_attempt_at_ms <= lease_until_ms` (o argumento) e, além deles, jobs `in_progress` com lease vencido; ordena por `next_attempt_at_ms`, `created_at_ms`, `id`. Testes: `claims_concorrentes_nunca_devolvem_o_mesmo_job` (8 tarefas, 40 jobs) e `dois_handles_do_mesmo_arquivo_tambem_nao_duplicam` (dois `Database` sobre o mesmo arquivo, como dois processos).
- **Lease vencido.** "Vencido" é `lease_until_ms IS NULL OR lease_until_ms <= agora`, onde `agora` vem do relógio da fila (injetável com `with_clock`), **não** do argumento `lease_until_ms` do `claim`, que é o *novo* prazo. Um job `in_progress` vencido volta a ser reivindicável (reentregue com `attempts + 1`). Se o lease venceu e `attempts >= max_attempts`, o job **não** é reentregue: antes de selecionar, o mesmo `claim_due_jobs` o move para `dead_letter` com `last_error_msg = 'lease expirado'` e `lease_until_ms = NULL`. Só afeta o domínio pedido. Testes: `lease_vencido_volta_a_ser_reivindicavel`, `lease_vencido_com_tentativas_esgotadas_vai_para_dead_letter`, `lease_vigente_com_tentativas_esgotadas_nao_vai_para_dead_letter`.
- **Dois caminhos para o mesmo lease vencido, com regras diferentes.** `requeue_stale_jobs` (`session_store.rs`, chamado por `recover_on_startup`, hoje via `kage-core doctor`) faz `UPDATE ... status = 'pending'` em `in_progress` com `lease_until_ms <= agora`, **sem olhar `attempts`** e sem pegar `lease_until_ms IS NULL`. Ou seja: após o `doctor`, um job com tentativas esgotadas volta a `pending` e é reivindicado de novo (com `attempts` passando de `max_attempts`) em vez de ir para `dead_letter`. Não há teste cobrindo essa interação.
- **`mark_completed`, `schedule_retry` e `mark_dead_letter`** são `UPDATE ... WHERE id = ?` sem checar o status atual: id desconhecido é no-op (como no `InMemoryJobQueue`), e eles também alteram um job que já esteja `completed`/`dead_letter`. Todos zeram `lease_until_ms`; `schedule_retry` e `mark_dead_letter` gravam o resumo do erro em `last_error_msg` (a coluna `last_error_kind` nunca é escrita).
- **Quem decide retry ou dead-letter não existe ainda.** O `ResilientRouter` só chama `enqueue`; ninguém chama `schedule_retry` nem `mark_dead_letter` em produção, e o laço consumidor que chamaria `claim_due_jobs` é **planejado** (não existe). A política de tentativas da fila (backoff entre tentativas duráveis) também. Nada na fila compara `attempts` com `max_attempts` ao reagendar: a única checagem é a do lease vencido, dentro do claim.

### Limitações conhecidas do `SqliteRouterJobQueue`

Estão documentadas no cabeçalho de `router_jobs.rs` e dependem do contrato da trait/do router, não da implementação:

1. **`lease_until_ms` tem duplo uso.** O argumento do `claim_due_jobs` é, ao mesmo tempo, o limite de vencimento (`next_attempt_at_ms <= lease_until_ms`) e o prazo do lease gravado. Quem chama precisa passar um instante futuro que sirva às duas coisas (herdado do `InMemoryJobQueue`).
2. **`mark_*` e `schedule_retry` sem *fencing*.** Não há token de posse: um worker que perdeu o lease ainda pode concluir ou reagendar um job que já foi reentregue a outro.
3. **Chave `exec-{now_ms}` pode colidir.** O `ResilientRouter` gera `idempotency_key = format!("exec-{}", now)` (`resilient.rs`); duas execuções esgotadas no mesmo milissegundo geram a mesma chave, e o segundo `enqueue` vira no-op (o segundo job se perde sem erro).
4. **`max_attempts` diverge.** A tabela tem `max_attempts DEFAULT 12`, mas o `ResilientRouter` cria o job com `max_attempts = 5` (e o `INSERT` do `SqliteRouterJobQueue` grava o valor do job, não o default).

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

1. **(Feito na T14)** `SqliteRouterJobQueue` em `kage-core-storage`; `SqliteArtifactHashStore` e a migração v3 (`export_artifact_hashes`). Falta **ligá-los**: o `ResilientRouter` ainda recebe só a fila em memória, e o agendador ainda não recebe o armazém SQLite (planejado).
2. Um laço consumidor para `pipeline_jobs` e outro para `router_jobs` (planejado; nenhuma tarefa da onda 2 cobre isso explicitamente).
3. Política de retry/dead-letter da fila durável do router (hoje só existem os métodos da porta).
4. Reprocessamento manual de jobs em `dead_letter`.
5. Alinhar `max_attempts` entre o SQL (12) e o `ResilientRouter` (5).
6. Decidir o que fazer com as limitações do `SqliteRouterJobQueue` (duplo uso do `lease_until_ms`, `mark_*` sem *fencing*, colisão de `exec-{now_ms}`), que exigem mudar o contrato da trait ou o `ResilientRouter`.
7. Alinhar `requeue_stale_jobs` (que ignora `attempts`) com o dead-letter por lease esgotado do `claim_due_jobs`.
