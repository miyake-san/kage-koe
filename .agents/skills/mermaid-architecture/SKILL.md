---
name: mermaid-architecture
description: Generate validated Mermaid architecture, sequence, routing, state, and error-flow documentation packages from agent or software system source code. Use for "generate mermaid diagram", "diagram my code", "agent architecture diagram", "sequence diagram from code", or "visualize agent workflow". For pixel-exact static PNG repo maps/banners use `repo-arch-maps`; for editable desktop diagrams use `drawio`; for interactive canvas sketches use `create-excalidraw-architecture`.
category: diagrams-viz
tags: [mermaid, architecture, agents, sequence-diagram, c4, documentation]
---

# Mermaid Architecture Documentation

Generate an accurate, validated Mermaid documentation package directly from source code, grounded in code citations and deterministic syntax linting.

## Workflow

1. **Inventory (Read First)**
   Read all relevant source files before drawing. Record: Agents, Tools, State/Schema, Orchestration/Routing, Memory/Persistence, Config/Models, Async/Concurrency, and Error Handling with exact `file:line` references.
   Classify the architecture (pattern, concurrency, state, memory, framework) by matching code markers in [references/patterns.md](./references/patterns.md). Never guess an ambiguous framework—ask one clarifying question (`graph-based`, `message-passing`, or `hierarchical`).
   *Done when* every component and framework marker maps to a verified file and line.

2. **Apply Accuracy Contract**
   - **EXPLICIT** (solid arrow `-->`): directly expressed in source code (`add_edge`, `Command`, function call, YAML edge).
   - **INFERRED** (dashed arrow `-.->` + note): implied by base classes, defaults, or runtime conventions. Always list under `Inferences:`.
   - **UNKNOWN** (label ends with `?` + `:::unknown` dashed border): referenced symbol missing from provided files. Add the partial-analysis banner at the top of the deliverable.
   Never draw a solid arrow for an inferred relationship.

3. **Choose Scope & Degradation**
   | Codebase / Input | Deliverable Scope |
   |---|---|
   | `< 50` lines, 1 agent, no tools | Diagram 1 (Architecture) + Architecture Summary |
   | `< 150` lines, 2–3 agents | Mandatory set: Diagrams 1 (Architecture), 2 (Sequence), 3 (Routing/Control Flow) |
   | Standard (`3–15` components) | Diagrams 1–3 + applicable optional diagrams (4 Class, 5 Data/State, 6 Parallel, 7 Error, 8 Memory) |
   | Large (`> 15` components or `> 30` nodes) | Split into **C4 layers**: L1 Context (5–8 nodes), L2 Container, L3 Component per container (generate L1 first; confirm which L2 containers to expand) |
   | Partial code provided | Add `> Partial analysis — missing: [...]` banner; suffix unknown nodes with `?` |

   *Done when* the Diagram Index matches scope without redundant diagrams.

4. **Draft Deliverable & Diagrams**
   Use clean templates from [references/templates.md](./references/templates.md), palettes from [references/themes.md](./references/themes.md), and framework archetypes from [references/patterns.md](./references/patterns.md).
   Follow [references/syntax-guard.md](./references/syntax-guard.md):
   - `%%{init: ...}%%` on line 1 of every block (no leading blank lines).
   - Always use `flowchart` (not legacy `graph`).
   - Use `<br/>` for line breaks in flowcharts (never `\n`); use `\n` only in sequence participant aliases/notes.
   - Wrap labels containing `()`, `{}`, `<>`, `:`, or `->` in double quotes: `A["fn(x) -> y"]`.
   - Keep complexity within bounds: `<= 30` nodes, `<= 40` edges, `<= 3` nested subgraphs, `<= 8` sequence participants.
   - Include Deliverable Header, System Inventory, per-diagram source excerpts + reading guide + inferences, and Architectural Notes & Risks.

5. **Validate Deterministically (Mandatory)**
   Save or pipe the Markdown/Mermaid output and run the bundled offline linter:
   ```bash
   python3 skills/experimental/mermaid-architecture/scripts/lint_mermaid.py <output.md>
   ```
   Optional flags: `--json` (machine-readable report), `--strict` (fail on warnings), `--mmdc` (also validate via Mermaid CLI if installed on `PATH`).
   If any error is reported, apply the 6-step Self-Repair Protocol in [references/syntax-guard.md](./references/syntax-guard.md) and re-run until exit code is `0`.
   *Done when* `lint_mermaid.py` exits `0` with zero errors and every solid edge has a code citation.

## Incremental Updates

When updating existing docs after code changes, re-inventory changed files only and update only affected diagrams (add `> Updated YYYY-MM-DD: <summary>` to each changed diagram's reading guide):

| Code Change | Diagrams to Update |
|---|---|
| New agent added | 1 (Architecture), 2 (Sequence), 3 (Routing) |
| New tool added | 1 (Architecture), 2 (Sequence if on happy path) |
| Routing / graph edges changed | 3 (Routing), 2 (Sequence), 1 (Architecture) |
| State or Pydantic schema changed | 5 (Data/State), 4 (Class) |
| Error/retry handling changed | 7 (Error & Recovery), 3 (Routing) |
| Checkpointer / memory changed | 8 (Memory Lifecycle) |
| Parallelism / `Send()` added | 6 (Parallel), 1 (Architecture) |

## References & Scripts

- [references/syntax-guard.md](./references/syntax-guard.md) — Escaping rules, complexity limits, 6-step self-repair, renderer compatibility matrix.
- [references/patterns.md](./references/patterns.md) — Code markers and clean `flowchart` templates for 16 agent/platform frameworks (including Microsoft Agent Framework, Sōgō `graph.yaml`, and Databricks Agent/Lakeflow).
- [references/templates.md](./references/templates.md) — Deliverable header, Diagrams 1–8, and C4 L1–L3 clean templates.
- [references/themes.md](./references/themes.md) — Accessible light/dark `%%{init}` configs, `classDef` palettes, and `linkStyle` conventions.
- [references/security.md](./references/security.md) — Offline execution and script safety guarantees.
- [scripts/lint_mermaid.py](./scripts/lint_mermaid.py) — Stdlib-only deterministic Mermaid syntax and complexity linter.

## Upstream Provenance

Adapted from [WYXNICK/agent-mermaid-skill](https://github.com/WYXNICK/agent-mermaid-skill) (MIT License, commit `db38fad0080c61a9996407189a731532968c7653`). See [UPSTREAM.md](./UPSTREAM.md) for full provenance and adaptations.
