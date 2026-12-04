# `.agents/` — Customizações Importadas de `sogo-agent-platform`

Este diretório contém uma curadoria dos artefatos de `sogo-agent-platform` diretamente relevantes para a arquitetura do `kage-koe` (**Rust + Tauri v2 + Swift bridge + Python Voice Studio sidecar + MCP + Markdown/DOCX/PDF + Obsidian + CI/CD**).

> **Nota sobre Plugins:** Foi verificado que `sogo-agent-platform` não possui pacotes de plugins no formato Antigravity (`plugin.json`); ele distribui artefatos canônicos (`agents/`, `skills/`, `instructions/`). Os artefatos selecionados abaixo foram copiados diretamente para os diretórios padrão descobertos automaticamente pelo Antigravity e harnesses compatíveis.

## Agentes Copiados (`.agents/agents/` — 12)
| Agente | Uso no `kage-koe` |
| :--- | :--- |
| `the-ironclad` | Especialista Rust (Core, FFI `unsafe`, traits, concorrência Tokio, Microsoft/Rust API Guidelines) |
| `the-pythonist` | Especialista Python (sidecar opcional `mod-voice-studio` / Voicebox FastAPI + MLX/PyTorch) |
| `principal-software-engineer` | Liderança técnica e orquestração entre Core e módulos |
| `se-architect` | Revisão arquitetural, NFRs (latência de áudio, memória, resiliência) |
| `the-architect-s-lens` | Auditoria de acoplamento, design patterns e fronteiras hexagonais |
| `planner` | Decomposição de milestones e plano de sprints |
| `coder` | Implementação incremental focada por crate/milestone |
| `reviewer` | Revisão de diffs contra critérios de aceite |
| `researcher` | Pesquisa técnica em fontes primárias (APIs Apple/Win32/PipeWire/crates) |
| `generative-ai-specialist` | Prompts de resumo, roteamento LLM, chat agêntico com citações |
| `git-hub-actions-expert` | Workflows seguros de build/release macOS/Windows/Linux |
| `story-audiobook-formatter` | Formatação de roteiros para narrativas e audiobooks no `mod-voice-studio` |

## Skills Copiadas (`.agents/skills/` — 19)
- **Linguagens & Stack:** `lang-rust`, `lang-typescript`, `lang-python`, `rust-mcp-server-generator`, `premium-frontend-ui`
- **Arquitetura & Entrega Spec-First:** `adr-skill`, `create-rfc`, `create-specification`, `create-implementation-plan`, `create-technical-spike`, `harness-delivery-workflow`, `mermaid-architecture`, `refactor`, `refactor-plan`, `handoff`
- **Domínio do Produto:** `docx-official` (conversor `.docx`), `obsidian-meeting-notes`, `obsidian-markdown` (layout compatível com Obsidian), `ai-engineering-lifecycle` (LLM/STT evals e roteamento)

## Regras Ativas (`.agents/rules/` — 4)
Mantidas enxutas para respeitar o orçamento de contexto automático:
- `rust.instructions.md`
- `python.instructions.md`
- `performance-optimization.instructions.md`
- `context-engineering.instructions.md`

## Referências Sob Demanda (`.agents/references/` — 2)
Guias extensos (>24 KB) movidos para leitura sob demanda para não saturar o contexto global:
- `github-actions-ci-cd-best-practices.instructions.md`
- `ai-prompt-engineering-safety-best-practices.instructions.md`
