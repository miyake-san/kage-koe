# Diagrama 1: anéis e dependências entre as crates

> Estado verificado em **2026-12-15**, sobre o commit `c2f35dc` (base do lote 4 da onda 2).
> Tudo que aparece com a marca **(planejado)** não existe no workspace hoje.

## Fontes (conferidas, não de memória)

- `Cargo.toml` da raiz (`[workspace].members` e `exclude`).
- Os `Cargo.toml` de cada crate em `crates/core/*` e `crates/modules/*`, e `apps/desktop/src-tauri/Cargo.toml`.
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
        diar["kage-core-diarization"]
        storage["kage-core-storage"]
        cli["kage-core-cli<br/>(binario kage-core)"]
    end

    subgraph EXTERNO["Anel Externo: crates/modules/* e apps/desktop"]
        summ["kage-mod-summarizer"]
        conv["kage-mod-converter"]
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
    storage --> bus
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

Folhas sem dependência interna: `kage-core-bus`, `kage-core-router`, `kage-core-diarization`, `kage-mod-converter`, `kage-mod-calendar`.

### O que o diagrama mostra (e que vale lembrar)

| Fato | Evidência |
|---|---|
| Nenhuma seta sai do Anel Interno para o Anel Externo. | Todos os `Cargo.toml` de `crates/core/*` só citam crates `kage-core-*`; `verify-boundaries.sh` bloqueia `kage-mod-*`, `tauri*`, `typst*`, `docx-rs`, `comrak`, `minijinja`, `axum` e `rmcp` na árvore transitiva do Core. |
| `rusqlite` só entra por `kage-core-storage`. | `grep rusqlite` nos `Cargo.toml`: um único resultado. O `verify-boundaries.sh` repete a checagem. Módulos recebem o handle injetado. |
| `kage-mod-scheduler` declara dependência de outro módulo (`kage-mod-converter`). | Permitido: a regra proíbe apenas Core → Módulos, não Módulo → Módulo. Hoje a aresta é só declarada: o lint `unused_dependencies` aponta `kage-core-storage` e `kage-mod-converter` como sem uso no scheduler (o `ArtifactHashStore` ainda é em memória). |
| `kage-mod-dictation`, `kage-mod-voice-studio`, `kage-mod-mcp` e `kage-core-diarization` são cascas finas. | Cada `src/lib.rs` tem entre 23 e 55 linhas (tipos e traits); a lógica ainda não existe. Por isso 6 das setas do Anel Externo para o Core (todas tracejadas e rotuladas) são intenção, não uso. Só `dictation -> bus`, `summarizer -> bus/router` e `desktop -> bus/storage` (esta última não verificável pelo lint, pois a crate está fora do workspace) aparecem como contínuas. |
| `kage-mod-calendar` e `kage-mod-converter` não dependem do Core. | Recebem dados por parâmetro (`.ics` local, `DocumentIr`). A integração acontece em quem os compõe (`apps/cli`, planejado). |
| As setas para `kage-core-router` (de `kage-core-stt`, `kage-mod-summarizer` e `kage-core-cli`) usam só o tipo `ProviderFailure`. | `grep kage_core_router` no código: nenhum uso de `ResilientRouter` fora da própria crate do router. O Apple Speech do `record` hoje não passa pelo roteador. |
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
| `apps/cli` (binário `kage`) | ADR-0004, RFC 07 §1.2.4 | Anel Externo; comporia `kage-core-*` + `kage-mod-*` (`convert`, `summarize`, `run-scheduled-exports`…). |
| `kage-mod-llm` | decisão do mantenedor em 2026-12-15 (`tarefas.md`) | Crate dos clientes LLM. |
| `kage-worker-stt` | ficha da T17 | Worker encerrável para o Whisper. Em andamento no lote 4; ainda não integrado na base deste diagrama. |
| `ArtifactHashStore` no `kage-core-bus` | decisão de 2026-12-15 (opção a), ficha da T14 | Hoje o scheduler guarda o hash em memória. |
