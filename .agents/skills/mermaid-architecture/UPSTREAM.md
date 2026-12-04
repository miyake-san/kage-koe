# Upstream Provenance

- **Upstream Repository:** https://github.com/WYXNICK/agent-mermaid-skill
- **Pinned Commit SHA:** `db38fad0080c61a9996407189a731532968c7653`
- **License:** MIT
- **Source Files Inspected:** `SKILL.md`, `references/syntax-guard.md`, `references/patterns.md`, `references/real-example.md`

## Adaptations Made for Sōgō

1. **Progressive Disclosure & Lean `SKILL.md`:** Refactored the 693-line upstream `SKILL.md` into a concise `SKILL.md` (<= 115 lines) plus focused reference files (`references/templates.md`, `references/themes.md`, `references/patterns.md`, `references/syntax-guard.md`, `references/security.md`).
2. **Harness-Agnostic Output:** Removed hardcoded `Analyzer: Claude (agent-mermaid skill)` branding from deliverable headers and templates.
3. **Mermaid Syntax Fixes:** Fixed upstream template bugs by replacing legacy `graph TB` with `flowchart TB`, replacing `\n` in flowchart labels with `<br/>`, and quoting square-bracket labels containing parentheses, arrows, or colons (`["..."]`).
4. **Expanded Framework Coverage:** Added code markers and clean `flowchart` templates in `references/patterns.md` for **Microsoft Agent Framework**, **Sōgō `platform/graph/graph.yaml`**, and **Databricks Agent Framework / Lakeflow** alongside the 13 upstream patterns.
5. **Deterministic Offline Linter:** Added `scripts/lint_mermaid.py` (Python stdlib-only, `shell=False`) to mechanically verify `%%{init}` placement, legacy `graph`, `\n` in flowcharts, unquoted special-character labels, balanced `subgraph`/`loop`/`alt`/`opt`/`par`/`critical`/`break`/`rect` vs `end`, balanced `sequenceDiagram` activations, node-count limits, and optional `mmdc` validation.
