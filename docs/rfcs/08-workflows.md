# RFC 08: Workflows (Gatilhos + Passos Encadeados via `pipeline_jobs`)

- **Status:** Aceita (A2) em 2026-12-15; motor ainda não implementado
- **Data:** 2026-12-11
- **Anel Arquitetural:** Anel Externo (`kage-mod-summarizer`, `kage-mod-converter`, `kage-mod-scheduler`, `kage-mod-mcp`) + `apps/cli`/`apps/desktop`. O Core **não conhece workflows**.
- **Decisão de origem:** [RFC 07 §6.1.2](07-master-blueprint.md#612-decisões-adicionais-do-mantenedor-2026-12-06) (*Workflows personalizados*) e [RFC 07 §6.1.2 decisão “Workflows”](07-master-blueprint.md).
- **Tarefa:** T12 (lote 1, onda 1). Lida pela **T08** (scheduler, lote 3).
- **Escopo:** especificação do motor genérico de workflows como generalização do `export_jobs` do agendador.

## 1. Contexto e Drivers de Decisão

O `kage-mod-scheduler` (RFC 04 §3.4) agenda *exportações* com disparo por cron, *post-session* e manual. O mantenedor decidiu generalizar isso num **motor de workflows** (RFC 07 §6.1.2): gatilhos variados + passos encadeados (resumir, converter, exportar, prompt LLM, webhook), declarados em TOML e duráveis via `pipeline_jobs`. As exportações agendadas viram um caso particular de workflow.

### 1.1 Drivers de Decisão
- **Gatilhos genéricos:** cron, fim de sessão, tag, evento de calendário e manual.
- **Passos encadeados:** resumir, converter, exportar, prompt LLM e webhook — com encadeamento (a saída de um alimenta o seguinte).
- **Durabilidade:** cada passo é um job em `pipeline_jobs` (outbox resilient, RFC 07 §3.3) — sobrevive a reinício.
- **Idempotência:** um workflow disparado duas vezes não duplica trabalho (dedupe por `dedupe_key` / hash de entrada).
- **Segredos:** credenciais de provedores/destinos vivem **só** no `SecretVault` (portáteis `PortableAgeVault`/`OsKeyringVault`, RFC 06 §6); nunca em TOML/SQLite/logs.
- **Privacidade:** `PrivacyProfile::AirGappedLocalOnly` bloqueia passos que tocam redes (webhook, LLM cloud), de forma estrutural.
- **Fronteira:** o Core (`kage-core-*`) não depende de workflows nem de `kage-mod-*`; o motor fica no anel externo e persiste via as portas de `kage-core-storage` (fila `pipeline_jobs`).

### 1.2 Decisão a tomar
Adotar um **formato TOML de workflow** (com JSON Schema), um **motor externo** que traduz gatilho → `pipeline_jobs`, e **migrar `export_jobs`** (agendador) para o novo modelo.

## 2. Alternativas (compara)

1. **A1 — Scheduler específico estendido (status quo deformado):** empilhar hacks no `kage-mod-scheduler` para cada novo gatilho/passo.
   - *Prós:* reutiliza `croner`/`export_jobs` existentes; migração menor.
   - *Contras:* tabela `export_jobs` fixa (colunas de artefato/destino específicas), acoplamento a exportação, sem encadeamento reutilizável, duplicação com `pipeline_jobs`; vai contra a decisão do mantenedor.
2. **A2 — Motor genérico de workflows (selecionado):** gatilhos e passos declarados em TOML; cada passo = job em `pipeline_jobs`; `DurabilityTask` com idempotência via hash; `export_jobs` vira um tipo de workflow (migração).
   - *Prós:* atende aos gatilhos e passos da RFC 07 §6.1.2; reutiliza a fila outbox resiliente já criada na T06; idempotente; extensível (passos novos = plugins).
   - *Contras:* exige migração dos `export_jobs` atuais; mais trabalho inicial; decisões de driver (ver §6) ficam em aberto para o mantenedor.
3. **A3 — Orquestrador declarativo em memória (Webhooks-ed outro):** DAG em memória, persistência só de “pedido”.
   - *Contras:* perda de steps em crash; sem retomada/backoff durável; choca com o requisito de durabilidade via `pipeline_jobs` e com a decisão de saída `DurableJobQueue`.

**Decisão recomendada:** A2. Os drivers de durabilidade, idempotência e segredos apontam para um motor externo sobre `pipeline_jobs`, mantendo a fronteira hexagonal intacta.

> **Decisão do mantenedor (2026-12-15):** aprovada a A2.

## 3. Componentes Propensos e Fronteira

```
Anel Externo (consumidor):
  kage-mod-scheduler   --- interpreta cron, fim de sessão, tag, calendário, manual → cria jobs
  kage-mod-summarizer  --- passo "resumir"
  kage-mod-converter   --- passo "converter"
  kage-mod-mcp         --- passo "prompt LLM" / "webhook" (HTTP)
  apps/cli (kage)      --- `kage workflow {list,validate,trigger,run}` ; `kage run-scheduled-exports` (legado)
  apps/desktop         --- UI

Anel Interno (Core, SEM conhecimento de workflows):
  kage-core-storage    --- fila `pipeline_jobs` (outbox) + `export_jobs` (migração) + FTS/sessões
  kage-core-router     --- roteamento durável de inferência (STT/LLM/TTS) p/ passos que usam LLM
  kage-core-bus        --- `CoreEvent::SessionCompleted`, `SessionStarted` como gatilhos
  kage-core-stt        --- (via router) para passos que dependem de transcrição já existente
```

O motor de workflows **não importa** nenhuma crate do Core além das portas (storage/queue, bus, router). Nenhuma crate do Core importa `kage-mod-*` ou o formato de workflows.

## 4. Especificação

### 4.1 Modelo de gatilhos
- `cron`: expressão `croner` + `chrono-tz` no fuso do usuário (DST-aware, transições testadas).
- `after_session`: dispara quando `CoreEvent::SessionCompleted` (outbox em `pipeline_jobs`, RFC 07 §1.2.2).
- `tag`: dispara por sessão com a tag filtro (`tag_filter`).
- `calendar`: dispara a partir de evento de calendário (fonte via `kage-mod-calendar`).
- `manual`: `kage workflow trigger <id>`.

Um workflow pode combinar vários gatilhos; cada disparo é **coalescido** quando no modo catch-up (o mesmo `dedupe_key` só é agendado uma vez).

### 4.2 Passos (steps)
Ordem fixa declarada no TOML (encadeamento: a saída de um passo vira entrada do seguinte):
- `summarize` (`template_id`, `function` de fusão) → chama `update_summary` (storage).
- `convert` (`from` = markdown, `to` = html/txt/srt/vtt/pdf/docx) → usa `kage-mod-converter`.
- `export` (`destination_kind` = LocalFolder/S3/SFTP/WebDAV/Webhook + `naming_pattern`) → escreve no destino.
- `prompt` (`provider`, `model`, `system`/`user` templates) → chama o LLM via `kage-core-router` (respeita `PrivacyProfile`).
- `webhook` (`url`, `method`, `payload` template) → POST/… (credenciais via `SecretVault`).

Cada passo é persistido como um job literal em `pipeline_jobs`:
- `job_kind` = `workflow_step:<workflow_id>:<step_idx>` (prefixo `workflow_` para distinguir de `summarize_session` etc.);
- `session_id` = sessão de contexto (quando aplicável);
- `dedupe_key` = `<workflow_id>:<trigger_key>:<step_idx>`, garantindo idempotência.
- Reutiliza os `job_kind` já existentes quando o passo é nativo da outbox (ex.: `summarize_session`).

### 4.3 Formato TOML (com JSON Schema)
Cada workflow é um arquivo `<workflow_id>.toml` (em `_system/workflows/` ou dirs do usuário):

```toml
[workflow]
id = "meeting-minutes"
enabled = true
# título/descrição para exibição
title = "Minutas de reunião"

[trigger]
kind = "after_session"          # cron | after_session | tag | calendar | manual
timezone = "America/Sao_Paulo"  # só p/ cron
cron_expr = ""                  # obrigatório p/ cron
tag_filter = ""                 # só p/ tag
post_session_delay_secs = 300

[[step]]
kind = "summarize"
template_id = "executive-minutes"

[[step]]
kind = "convert"
to = "pdf"

[[step]]
kind = "export"
destination_kind = "LocalFolder"
destination_folder = "~/Exports"
naming_pattern = "{YYYY}-{MM}-{DD}_{slug}.{ext}"
```

**JSON Schema** (resumo; arquivo completo em `docs/rfcs/08-workflows.schema.json` na onda que implementar):
- `workflow.id`: string regex `^[a-z0-9][a-z0-9-_]*$`.
- `trigger.kind`: enum.
- `step[].kind`: enum dos 5 passos.
- `$ref` para `SecretVault` references como `secrets://<key>` (nunca credencial em claro).
- Desconhecidos → erro de validação (modo estrito).

### 4.4 Durabilidade e idempotência
- **Durabilidade via `pipeline_jobs`:** a outbox (T06) garante que o `summarize_session` nativo e qualquer passo posicionado na MESMA transação da finalização sobrevive a crash; passos disparados por cron/manual são enfileirados de forma atômica antes de publicar qualquer evento.
- **Idempotência:** `dedupe_key` único por `(workflow, trigger_key, step_idx)`; um passo já `succeeded` não roda de novo; hash (`source_hash` / `content_sha256`) para exportação incremental (RFC 07 §3.3 `export_artifact_hashes`).
- **Retry/backoff:** reutiliza `PipelineJobQueue` (T06): `fail_retryable` com backoff exponencial + jitter e `dead_letter` após `max_attempts`.

### 4.5 Segredos
Toda credencial (provedor LLM, destino remoto, webhook token) é referenciada por `secrets://<name>` e resolvida via `SecretVault` no momento da execução (modo `Installed` → `OsKeyringVault`; modo `Portable` → `PortableAgeVault`). Nenhum segredo aparece no TOML, SQLite (`destination_config_json` guarda só referência/`destination_fingerprint`), `metadata.json` ou logs.

### 4.6 Migração do `export_jobs`
- Nova tabela/colunas: `workflows(workflow_id PK, enabled, trigger_* , steps_json)`.
- `export_jobs` vira um **tipo de workflow** de passo único (`export`), trigado por `cron`/`after_session`/`both`.
- Migração de dados: cada linha de `export_jobs` origina um `<workflow_id>.toml` equivalente (um por job), preservando `enabled`, `cron_expr`, `timezone`, `trigger_mode`, `post_session_delay_secs`, `naming_pattern`, `destination_*`, `calendar_filter`, `tag_filter`, `catch_up_on_wake`.
- Compatibilidade: `kage run-scheduled-exports` continua funcionando lendo os workflows migrados (modo legado por uma onda), enquanto o `export_jobs` não é removido.
- **OS command:** `kage workflow {list, validate <file>, trigger <id>, run <id>}`.

### 4.7 API / eventos
- `CoreEvent::WorkflowStepCompleted { workflow_id, session_id, step_kind, ok }` (anexo via bus).
- `CoreCommand`/`kage workflow` dispara `RunWorkflow { workflow_id, trigger }`.

## 5. Riscos

| Risco | Mitigação |
|---|---|
| Ordem DST / fuso errado no cron | `croner` + `chrono-tz` + testes de transição (`America/New_York`) |
| Duplicação de disparos após suspensão | catch-up coalescido (dedupe_key) |
| Passo parcial em crash | jobs atômicos na transação; retomada via `recover_on_startup` |
| Segredo vazado em log/TOML | referência `secrets://` + redação em logs; validação de schema rejeita segredo em claro |
| Injecção de prompt (passo `prompt`) | transcrição/dados delimitados como dado (nunca instrução), como o `kage-mod-summarizer` (T07) |
| `export_jobs` legado divergindo | migração bidirecional verificada em teste; modo legado temporário |
| Workflows dependentes de rede em AirGapped | filtro estrutural por `PrivacyProfile` antes de execução |

## 6. Perguntas em aberto (decisões do mantenedor; não decidir aqui)

> **Resolvidas em 2026-12-15.** O mantenedor aprovou a A2 e delegou as demais ao orquestrador ("o que fizer mais sentido e com menos trade-offs"). O critério foi: menor superfície nova, sem dependência nova e sem fechar portas. O texto original das perguntas segue abaixo, com a resposta ao lado.
>
> 1. **Schema:** inline neste documento agora; o arquivo `08-workflows.schema.json` nasce junto com o motor (onda 3), escrito à mão e validado contra as fixtures, porque nenhuma tarefa da onda 2 implementa o motor.
> 2. **Escopo da 1ª implementação:** só o passo `export` com os gatilhos `cron`, `after_session` e `manual` (é a migração do agendador). `summarize`, `convert`, `prompt` e `webhook` entram em seguida, um por vez. As tarefas T13, T14 e T15 já entregam os blocos de `convert` e `summarize`.
> 3. **Nomes determinísticos:** aceito `{slug}_{tipo}.{ext}` e `{WORKFLOW_HASH}` no `naming_pattern`.
> 4. **Webhook:** assinatura HMAC-SHA256 **opcional** (chave em `secrets://`), cabeçalho `X-Kage-Signature`; padrão de 10 s de timeout e 3 tentativas com backoff exponencial e jitter, via `PipelineJobQueue`.
> 5. **UI:** só importa e valida TOML nesta onda; o editor visual fica para depois.
> 6. **`run-scheduled-exports`:** alias do workflow legado por **uma** onda; depois sai.
>
> Consequência para o código: o `ArtifactHashStore` sobe para `kage-core-bus` (a trait fica no core; o storage a implementa em SQLite; o scheduler só a consome). O motor de workflows em si não está na onda 2.

1. **Schema/versionamento:** publicar o JSON Schema como arquivo separado (`08-workflows.schema.json`) já nesta onda, ou inline no doc e arquivo só na implementação?
2. **Escopo da 1ª implementação:** começar só com passo `export` + gatilho `cron` (migração do agendador) e depois os demais, ou implementar os 5 passos juntos?
3. **Referência de passo para arquivo:** um passo pode referenciar um "artifact" gerado por outro passo via nome determinístico — aceitamos o protocolo de nomes `{slug}_{tipo}.{ext}` e `{WORKFLOW_HASH}` no `naming_pattern`?
4. **Webhook** seguro: suportar assinatura HMAC (chave no `SecretVault`)? Timeout/retry padrão para webhooks?
5. **UI:** a `apps/desktop` ganha editor visual de workflows, ou apenas importa/valida TOML nesta onda?
6. **`kage run-scheduled-exports`:** manter como alias do workflow legado em quantas ondas?

## 7. Plano de testes (proposta)

- Unidade (motor): TOML inválido → erro de validação; workflow `after_session` gera exatamente 1 cadeia de `pipeline_jobs` em transação (idempotência); passo de export reexporta só o que mudou (hash).
- Cron: próximas execuções em transição DST; catch-up coalescido após suspensão simulada.
- Segredos: referência `secrets://` resolvida, e nenhuma credencial em claro no banco.
- Migração: `export_jobs` → workflow TOML → de volta, sem perda (fixture).
- Fronteira: `verify-boundaries` continua OK; nenhuma crate do Core importa o formato de workflows.
- Em hardware: `kage workflow run <id>` num workspace descartável.

## 8. Referências

- [RFC 07 §6.1.2 Workflows](07-master-blueprint.md#612-decisões-adicionais-do-mantenedor-2026-12-06)
- [RFC 07 §3.3 DDL `pipeline_jobs`, `export_jobs`/`export_runs`/`export_artifact_hashes`](07-master-blueprint.md#33-ddl-sqlite-unificado-livre-de-conflitos)
- [RFC 04 §3.4 Agendador](04-storage-templates-converter-scheduler.md)
- [RFC 06 §6 Cofre de Segredos](06-build-packaging-security.md)
- Tarefa [T08](../handoff/tarefas.md) (scheduler) lê esta RFC.