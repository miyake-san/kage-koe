# ADR-0004: Split de CLIs (`kage-core` vs `kage`) e Particionamento SwiftPM em 4 Targets

- **Status:** Aceito
- **Data:** 2026-12-05
- **Origem:** [RFC 07 §1.2.4 e §6.1](../rfcs/07-master-blueprint.md)

## Contexto
O stub inicial de `kage-core-cli` anunciava `run-scheduled-exports`, que pertence ao `kage-mod-scheduler` (Anel Externo); manter isso no Core violaria [ADR-0001](0001-rust-tauri-hexagonal-core.md). A alternativa de rodar jobs via `KageKoe --headless` carregaria WebKit/AppKit/GTK a cada execução do LaunchAgent (5 min) e em `mcp stdio`. Do lado nativo, um único target Swift `KageMacBridge` agrupa Core Audio, Speech, AppKit (stealth) e EventKit, então linká-lo no Core arrastaria AppKit e EventKit para `kage-core`.

## Decisão
1. **Duas CLIs por anel:**
   - `crates/core/kage-core-cli` → binário **`kage-core`** (Anel Interno): somente `record`, `transcribe`, `sessions`, `search`, `status`, `doctor`, `models`.
   - `apps/cli` → binário **`kage`** (Anel Externo): compõe `kage-core-*` + `kage-mod-*` e expõe `run-scheduled-exports`, `summarize`, `convert`, `schedule`, `calendar`, `voice`, `mcp`, `vault`, `dictation`.
2. **SwiftPM particionado:** base interna `KageMacFFI` (só `Foundation`) + produtos estáticos `KageMacAudio`, `KageMacSpeech`, `KageMacStealth` (AppKit) e `KageMacCalendar` (EventKit). O Core linka apenas `KageMacAudio`/`KageMacSpeech`.
3. A fronteira é verificada por `just verify-boundaries` (inclui `otool -L` garantindo ausência de AppKit/EventKit em `kage-core`).

## Consequências
- **Positivas:** jobs agendados e MCP rodam sem WebView; o Core continua compilável e testável isoladamente; violações de fronteira viram falha de build/CI.
- **Trade-offs:** dois binários para assinar e empacotar (ambos precisam de `__TEXT,__info_plist` e assinatura inside-out — [ADR-0003](0003-self-signed-local-codesign-tcc.md)); mais targets SwiftPM para manter.
- **Status de implementação (2026-12-05):** placeholder removido de `kage-core`; `Package.swift` particionado, com `KageMacFFI` como alvo C (RFC 07 §6.1.1); `just verify-boundaries` também verifica os imports dos alvos Swift do Core. `apps/cli` fica para o Marco 2.
