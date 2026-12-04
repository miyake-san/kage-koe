---
name: harness-delivery-workflow
description: "Enforces the repository's spec-first delivery lifecycle. Use for any engineering, AI, FDE, Databricks, or structured content change that must begin with 5–10 questions and include a spec, RFC, Excalidraw architecture, and ADR before implementation."
category: architecture-planning
tags: [testing, security]
---

# Harness Delivery Workflow

## Required process

1. Classify intent, domain, archetype, workflow, risk, dependencies, and likely specialists.
2. Ask 5–10 concise discovery questions. Prefer one batch; ask follow-ups only when an answer creates material ambiguity.
3. Restate the answers, assumptions, scope, non-goals, and success measures. Obtain approval.
4. Create the specification.
5. Create an RFC comparing viable alternatives and operational trade-offs.
6. Create an editable `.excalidraw` architecture and an SVG/PNG projection when tooling permits.
7. Create the ADR that records the approved decision and revisit triggers.
8. Break delivery into tracer-bullet increments with tests and evidence.
9. Implement only after all five gates are approved.
10. Verify, review, update decision artifacts when reality diverges, and report evidence.

Run `python3 scripts/ai_harness.py work-start` when this repository's CLI is available. Hooks are enforcement, not authors: they may block premature implementation but must not invent decisions or approve gates.

## Exit criteria

- Discovery contains 5–10 answered questions.
- Spec, RFC, Excalidraw, and ADR link to each other.
- Acceptance criteria have evidence.
- Tests and operational validation are recorded.
- Limitations, rollback, teardown, and follow-up ownership are explicit.
