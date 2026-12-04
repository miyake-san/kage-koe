---
name: ai-engineering-lifecycle
description: "Designs and validates production AI applications across baselines, RAG, agent workflows, tools, evals, guardrails, observability, latency, cost, deployment, and human ownership. Use for LLM or agentic application work rather than model-training research."
category: ml-ai
tags: [llm, rag, security, testing, mcp]
---

# AI Engineering Lifecycle

1. Follow `harness-delivery-workflow` and establish a non-LLM baseline.
2. Define user outcome, data contract, model boundary, tool contract, structured outputs, and human decisions.
3. Create representative golden, adversarial, safety, and failure evaluation cases.
4. Select retrieval, agent/workflow, model routing, memory, and hosting only through the RFC.
5. Prototype one traceable end-to-end path.
6. Measure quality, groundedness, safety, latency, reliability, and cost.
7. Add prompt-injection defenses, least-privilege tools, data isolation, approval boundaries, audit, and fallback.
8. Instrument inputs, outputs, tool calls, retrieval, evals, errors, latency, cost, and version identifiers without leaking sensitive data.
9. Define rollout, rollback, model/prompt/data versioning, and accountable owners.
10. Run a production-readiness review against the specification.

## Architecture Diagrams (Draw.io)

When documenting RAG pipelines, agent workflows, tool boundaries, or guardrail architectures, use `drawio-skill`:

- Resolve vendor/model icons across 321 AI/LLM logos with `python3 skills/experimental/drawio-skill/scripts/aiicons.py "<brand>" --embed` so diagrams stay self-contained in offline/corporate reviews.
- Lint diagram geometry and XML correctness with `python3 skills/experimental/drawio-skill/scripts/validate.py <diagram.drawio> --score`.
- Enforce trust-boundary, ownership, and guardrail architecture checks with `python3 skills/experimental/drawio-skill/scripts/diagramctl.py test <diagram.drawio> --rules <policy.yml>`.
