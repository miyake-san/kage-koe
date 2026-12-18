# Diagrama 1: anéis e dependências entre as crates

> Estado verificado em **2026-12-15**, sobre o commit `3b31d09` (lote 4 da onda 2 integrado: T13, T14 e T17).
> Tudo que aparece com a marca **(planejado)** não existe no workspace hoje.

## Fontes (conferidas, não de memória)

- `Cargo.toml` da raiz (`[workspace].members` e `exclude`).
- Os `Cargo.toml` de cada crate em `crates/core/*`, `crates/modules/*` e `apps/cli`, e `apps/desktop/src-tauri/Cargo.toml`.
- `cargo tree --workspace --offline -e normal --depth 1` (confirma as arestas normais).
- `native/macos-bridge/Package.swift` e os `build.rs` de `kage-core-audio` e `kage-core-stt`.
- `scripts/verify-boundaries.sh` (a regra que impede o Core de alcançar o Anel Externo).
- `AGENTS.md` §2, ADR-0001 e ADR-0004.

## Como ler

- Uma seta `A --> B` significa **"A depende de B"** em `[dependencies]`.
- Seta tracejada `A -.-> B` é dependência **opcional** (atrás de feature), **só de teste** (`[dev-dependencies]`) ou **declarada no `Cargo.toml` mas sem uso no código** (o rótulo diz qual). Esta última aparece no `cargo clippy` como `warning: unused dependency` (lint `cargo::unused_dependencies`): vale para as arestas de `kage-mod-scheduler`, `kage-mod-dictation`, `kage-mod-voice-studio` e `kage-mod-mcp` rotuladas "declarada, sem uso".
- O Anel Interno nunca aponta para o Anel Externo. Esse é o invariante que o `verify-boundaries.sh` prova a cada execução.

## Crates Rust

```mermaid
flowchart LR
    subgraph INTERNO["Anel Interno: crates/core/*"]
        bus["kage-core-bus"]
        audio["kage-core-audio"]
        vad["kage-core-vad"]
        router["kage-core-router"]
        stt["kage-core-stt"]
        wstt["kage-worker-stt<br/>(binario worker, processo filho)"]
        wproto["kage-worker-protocol<br/>(protocolo IPC, folha)"]
        diar["kage-core-diarization"]
        storage["kage-core-storage"]
        cli["kage-core-cli<br/>(binario kage-core)"]
    end

    subgraph EXTERNO["Anel Externo: crates/modules/*, apps/cli e apps/desktop"]
        kagecli["apps/cli, pacote kage-cli<br/>(binario kage)"]
        summ["kage-mod-summarizer"]
        llm["kage-mod-llm<br/>(clientes BYOK)"]
        conv["kage-mod-converter<br/>(+ binario kage-pdf-worker)"]
        sched["kage-mod-scheduler"]
        cal["kage-mod-calendar"]
        voice["kage-mod-voice-studio"]
        dict["kage-mod-dictation"]
        mcp["kage-mod-mcp"]
        desktop["apps/desktop/src-tauri<br/>(fora do workspace)"]
    end

    %% Dentro do Anel Interno
    audio --> bus
    vad --> bus
    stt --> bus
    stt --> router
    stt --> vad
    stt --> wproto
    wstt --> wproto
    wstt -.->|"dev-dependency<br/>(testes de integracao usam o cliente)"| stt
    wstt -.->|"dev-dependency"| bus
    wstt -.->|"dev-dependency"| router
    storage --> bus
    storage --> router
    cli --> audio
    cli --> bus
    cli --> storage
    cli --> stt
    cli --> vad
    cli -.->|"opcional: feature macos-live<br/>e dev-dependency"| router
    audio -.->|"dev-dependency (testes)"| storage

    %% Anel Externo consumindo o Core (nunca o contrario)
    summ --> bus
    summ --> router
    summ --> storage
    summ --> llm
    llm --> bus
    llm --> router
    kagecli --> conv
    kagecli -->|"logs (T19)"| cli
    sched --> bus
    sched -.->|"declarada, sem uso"| storage
    sched -.->|"declarada, sem uso"| conv
    voice -.->|"declarada, sem uso"| stt
    dict -.->|"declarada, sem uso"| audio
    dict --> bus
    dict -.->|"declarada, sem uso"| stt
    mcp -.->|"declarada, sem uso"| storage
    desktop --> bus
    desktop --> storage
```

Folhas sem dependência interna (em `[dependencies]`): `kage-core-bus`, `kage-core-router`, `kage-core-diarization`, `kage-worker-protocol`, `kage-mod-converter`, `kage-mod-calendar`. Desde a T26 (2026-12-16), o `kage-core-stt` e o `kage-worker-stt` dependem só do `kage-worker-protocol`; o worker cita `kage-core-stt` apenas em `[dev-dependencies]` (testes de integração), e o ciclo deixou de existir. Desde a T19, o `kage` (apps/cli) depende da lib `kage-core-cli` para o módulo de logs.

### O que o diagrama mostra (e que vale lembrar)

| Fato | Evidência |
|---|---|
| Nenhuma seta sai do Anel Interno para o Anel Externo. | Todos os `Cargo.toml` de `crates/core/*` só citam crates `kage-core-*`; `verify-boundaries.sh` bloqueia `kage-mod-*`, `tauri*`, `typst*`, `docx-rs`, `comrak`, `minijinja`, `axum` e `rmcp` na árvore transitiva do Core. |
| `rusqlite` só entra por `kage-core-storage`. | `grep rusqlite` nos `Cargo.toml`: um único resultado. O `verify-boundaries.sh` repete a checagem. Módulos recebem o handle injetado. |
| `kage-mod-scheduler` declara dependência de outro módulo (`kage-mod-converter`). | Permitido: a regra proíbe apenas Core → Módulos, não Módulo → Módulo. Hoje a aresta é só declarada: um `grep` por `kage_core_storage` e `kage_mod_converter` em `crates/modules/kage-mod-scheduler` não acha uso (o scheduler só consome a porta `ArtifactHashStore` do bus, com a versão em memória; quem injetar o `SqliteArtifactHashStore` é o chamador, ainda inexistente). A aresta `scheduler -> bus` passou a ser usada na T14 (`hash_store.rs` reexporta a porta; `error.rs` converte `ArtifactStoreError`). |
| `kage-core-storage` agora depende de `kage-core-router`. | T14: `SqliteRouterJobQueue` implementa `kage_core_router::DurableJobQueue` (`router_jobs.rs`). É Core → Core, sem violar o invariante; o router continua sem depender de nada interno. Ver [diagrama 3](03-filas-de-jobs.md). |
| O `ArtifactHashStore` mora em `kage-core-bus`; a implementação SQLite, em `kage-core-storage`. | `kage-core-bus/src/artifact_store.rs` define a porta; `kage-core-storage/src/artifact_hashes.rs` define `SqliteArtifactHashStore` (tabela `export_artifact_hashes`, migração `core_storage` v3). O storage não depende do scheduler. |
| `kage-worker-stt` é uma crate do Core e `kage-core-stt` depende dela. | `kage-core-stt/Cargo.toml` declara `kage-worker-stt` (só o protocolo IPC; o `whisper-rs` fica atrás da feature `whisper` do worker, desligada por padrão). O cliente (`WhisperWorkerProvider`, `whisper_worker.rs`) sobe o binário `kage-worker-stt` como processo filho. Nenhum binário (`kage-core record`/`transcribe`) liga esse provedor hoje: `grep WhisperWorkerProvider` só acha a própria crate e os testes do worker. `AGENTS.md` §2 ainda não lista `kage-worker-stt` entre as crates do Core. |
| `kage-mod-dictation`, `kage-mod-voice-studio`, `kage-mod-mcp` e `kage-core-diarization` são cascas finas. | Cada `src/lib.rs` tem entre 23 e 55 linhas (tipos e traits); a lógica ainda não existe. Por isso 6 das setas do Anel Externo para o Core (todas tracejadas e rotuladas) são intenção, não uso. Só `dictation -> bus`, `scheduler -> bus`, `summarizer -> bus/router` e `desktop -> bus/storage` (esta última não verificável pelo lint, pois a crate está fora do workspace) aparecem como contínuas. |
| `kage-mod-calendar` e `kage-mod-converter` não dependem do Core. | Recebem dados por parâmetro (`.ics` local, `DocumentIr`). Quem compõe o conversor é o `apps/cli`; o calendário ainda não é composto por ninguém. |
| `apps/cli` (pacote `kage-cli`, binário `kage`) existe e só depende de `kage-mod-converter` (mais `clap` e `thiserror`). | `apps/cli/Cargo.toml` e `cargo tree --workspace --offline -e normal --depth 1`. O único subcomando é `kage convert` (`apps/cli/src/main.rs`). Não depende de nenhuma crate `kage-core-*`; o `Cargo.toml` registra que os comandos que leem sessões (e, com eles, o `kage-core-storage`) vêm depois. |
| Lote 5 (2026-12-16): `kage-mod-llm` (T15) depende de `kage-core-bus` (`SecretVault`) e `kage-core-router` (`RoutedProvider`, `ResilientRouter`); o summarizer passa a depender dele e do `kage-core-storage` (`update_summary`). O conversor ganha o binário `kage-pdf-worker` (T21). | `Cargo.toml` de `kage-mod-llm` e `kage-mod-summarizer`; `kage-mod-llm` não depende do summarizer. |
| As setas para `kage-core-router` (de `kage-core-stt` e `kage-core-cli`) usam só o tipo `ProviderFailure`; o `kage-mod-llm` usa o `ResilientRouter` (T15). A de `kage-core-storage` usa `DurableJobQueue` e os tipos de job. | `grep kage_core_router` no código: nenhum uso de `ResilientRouter` fora da própria crate do router. O Apple Speech do `record` hoje não passa pelo roteador. |
| `apps/desktop/src-tauri` está em `exclude` do workspace. | `Cargo.toml` da raiz. Só declara `kage-core-bus`, `kage-core-storage`, `tauri`, `serde*`. Não entra em `cargo test --workspace`. |

## Ponte Swift (macOS)

A ponte é particionada em quatro produtos estáticos mais uma base de tipos C (ADR-0004). O Core só linka **Audio** e **Speech**; AppKit e EventKit ficam fora dele.

```mermaid
flowchart LR
    subgraph RUST["Rust"]
        audio["kage-core-audio"]
        stt["kage-core-stt"]
        desktop["apps/desktop<br/>(planejado: linka Stealth)"]
        cal["kage-mod-calendar<br/>(planejado: linka Calendar)"]
    end

    subgraph SWIFT["native/macos-bridge (SwiftPM)"]
        ffi["KageMacFFI<br/>(so tipos C, sem frameworks Apple)"]
        sa["KageMacAudio<br/>CoreAudio, AudioToolbox, AVFoundation"]
        ss["KageMacSpeech<br/>Speech, AVFoundation"]
        sst["KageMacStealth<br/>AppKit"]
        sc["KageMacCalendar<br/>EventKit"]
    end

    audio -->|"feature macos-process-tap<br/>build.rs roda swift build"| sa
    stt -->|"feature macos-apple-speech<br/>build.rs roda swift build"| ss
    desktop -.->|planejado| sst
    cal -.->|planejado| sc

    sa --> ffi
    ss --> ffi
    sst --> ffi
    sc --> ffi
```

- Sem as features `macos-process-tap` e `macos-apple-speech`, os `build.rs` não chamam o Swift e as crates compilam em qualquer SO (é isso que permite o job Linux do CI).
- `KageMacStealth` e `KageMacCalendar` existem como alvos SwiftPM, mas nenhuma crate Rust os linka ainda.
- O `verify-boundaries.sh` falha se `KageMacFFI`, `KageMacAudio` ou `KageMacSpeech` importarem `AppKit`, `EventKit`, `Cocoa` ou `SwiftUI`.

## Previstos e ainda inexistentes (planejado)

Estes nomes aparecem em ADR/RFC/fichas, mas **não há crate no workspace hoje**. Não desenhei arestas para eles de propósito.

| Item | De onde vem | Observação |
|---|---|---|
| `kage-mod-llm` | decisão do mantenedor em 2026-12-15 (`tarefas.md`, T15, lote 5) | Crate nova em `crates/modules/kage-mod-llm` (Anel Externo) com os clientes LLM BYOK. |
| Motor de workflows | RFC 08, `tarefas.md` (onda 3) | Anel Externo; o Core não conhece workflows. Fora da onda 2. Sem ele, também não existem as tabelas `export_jobs`/`export_runs`/`workflows`. |

Já existem, mas só em parte (o que falta continua **planejado**):

| Item | O que existe | O que ainda é planejado |
|---|---|---|
| `apps/cli` (binário `kage`) | Crate e subcomando `kage convert` (T13), com dependência só de `kage-mod-converter`. | Os subcomandos `summarize`, `schedule`, `run-scheduled-exports` e os que leem sessões (e, com eles, a dependência de `kage-core-storage` e de outros `kage-mod-*`). |
| `kage-worker-stt` | Crate, binário, protocolo IPC, `FakeEngine` e cliente `WhisperWorkerProvider` em `kage-core-stt` (T17). O motor Whisper real fica atrás da feature `whisper`, desligada por padrão. | Ligar o provedor ao `record`/`transcribe`; Parakeet (a doc do crate cita "depois Parakeet"). |
| `ArtifactHashStore` | Porta em `kage-core-bus` e `SqliteArtifactHashStore` em `kage-core-storage` (T14). | Injetar o armazém SQLite no agendador: hoje o scheduler só tem a versão em memória e nenhum chamador de produção. |
