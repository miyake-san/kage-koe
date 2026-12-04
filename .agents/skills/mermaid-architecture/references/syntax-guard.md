# Mermaid Syntax Guard — Escaping, Thresholds & Self-Repair

Validate every generated Mermaid block with `scripts/lint_mermaid.py` and the rules below before presenting output.

## 1. Universal Rules

### `%%{init}` Directive
- Must be **line 1** of the Mermaid code block (no leading blank lines or comments).
- Use single quotes inside the directive for broadest parser compatibility:
  `%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6'}}}%%`

### Comments & Node IDs
- Place `%%` comments on their own line—never append inline comments to node/edge lines or inside `%%{init}`.
- Node and subgraph IDs must start with a letter or underscore and use only `[A-Za-z0-9_-]` (for subgraphs: `[A-Za-z0-9_]`). Never use spaces, dots, or colons in IDs.

### Escaping Special Characters in Labels
| Character | Risk | Safe Form |
|---|---|---|
| `(` `)` | Parsed as rounded/stadium shape delimiters | `A["fn(arg)"]` |
| `{` `}` | Parsed as decision diamond | `A["dict{k: v}"]` |
| `<` `>` | Parsed as asymmetric shape | `A["List&lt;str&gt;"]` or `A["List[str]"]` |
| `"` | Breaks quoted label | `&quot;` or single quote inside `["..."]` |
| `\|` | Parsed as edge label delimiter | `&#124;` inside `["..."]` |
| `#` / `&` | Parsed as hex color or HTML entity | Wrap in `["..."]` or use `&amp;` |
| Line breaks | `\n` renders literally in many flowchart renderers | Use `<br/>` in `flowchart`; use `\n` only in `sequenceDiagram` aliases/notes |

**Golden rule:** Wrap any label containing punctuation, spaces + symbols, or multiple lines in `["..."]`.

## 2. Flowchart Rules

- Always declare `flowchart TB` / `flowchart TD` / `flowchart LR` (never legacy `graph`).
- Define all `classDef` lines immediately after `flowchart <dir>`, before any nodes or subgraphs.
- Always quote edge labels containing spaces or symbols: `A -->|"tool_call(query)"| B`.
- Subgraph syntax:
  ```mermaid
  subgraph WorkerLayer["Worker Agents"]
      direction TB
      W1["researcher"]:::agent
  end
  ```
- Keep `linkStyle` indices 0-based in exact edge definition order, or use `linkStyle default` plus selective overrides.

## 3. Sequence Diagram Rules

- Declare `autonumber` on the line directly after `sequenceDiagram`.
- Quote display names with spaces: `participant SUP as "supervisor_agent"`.
- Prefer `+`/`-` activation shorthand (`A->>+B: call`, `B-->>-A: return`) and balance every `+` with a matching `-`.
- Close every `loop`, `alt`, `opt`, `par`, `critical`, `break`, and `rect` block with `end`.
- Never use `classDef` or `:::` inside `sequenceDiagram`.

## 4. Complexity Thresholds

| Metric | Max Threshold | Action When Exceeded |
|---|---|---|
| Total nodes per diagram | **30** | Split into C4 L1 / L2 / L3 layers |
| Edges per diagram | **40** | Group related flows or split by scenario |
| Subgraph nesting depth | **3 levels** | Flatten or extract inner subgraph to its own diagram |
| Sequence participants | **8** | Split into separate scenario sequence diagrams |
| Single-line label length | **50 chars** | Wrap with `<br/>` (flowchart) or `\n` (sequence) |

## 5. Six-Step Self-Repair Protocol

When `lint_mermaid.py` or a renderer reports a failure:

1. **Bracket & Quote Audit:** Verify every `[`, `(`, `{`, `"` is balanced and special chars in labels are wrapped in `["..."]`.
2. **Block & Activation Balance:** Match every `subgraph`/`loop`/`alt`/`opt`/`par`/`critical`/`break`/`rect` with `end`, and balance every `+`/`-` activation.
3. **Strip Styling:** Temporarily remove `%%{init}`, `classDef`, and `linkStyle` to isolate whether styling or topology caused the error.
4. **Isolate Subgraphs & Edges:** Verify every referenced node ID is valid and test subgraphs independently.
5. **Normalize Labels:** Quote all labels (`["..."]`), replace `\n` with `<br/>` in flowcharts, replace raw HTML with entities, and shorten labels below 30–50 chars.
6. **Clean Fallback:** If a target renderer (e.g., Confluence) still rejects advanced directives, emit a minimal `flowchart` without `%%{init}` or `direction` inside subgraphs and document the renderer limitation.

## 6. Renderer Compatibility Matrix

| Feature | Mermaid.live | GitHub | VS Code | Confluence |
|---|---|---|---|---|
| `%%{init}` themes | Supported | Supported | Supported | Partial |
| `classDef` / `:::` | Supported | Supported | Supported | Supported |
| `linkStyle` | Supported | Supported | Supported | Limited |
| `subgraph` nesting | 3+ levels | 2–3 levels | 3 levels | 2 levels |
| `par` / `rect` (sequence) | Supported | Supported | Supported | Supported |
| `classDiagram` notes | Supported | Supported | Supported | Partial |
| `direction` inside subgraph | Supported | Supported | Supported | Unsupported |
| Dark `themeVariables` | Supported | Auto-themed | Supported | Unsupported |

**Safe default:** Target GitHub Flavored Markdown; avoid `direction` inside subgraphs when Confluence compatibility is required.
