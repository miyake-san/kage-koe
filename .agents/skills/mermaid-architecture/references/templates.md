# Clean Mermaid Documentation Templates

All templates below follow `references/syntax-guard.md` (`flowchart` instead of legacy `graph`, `<br/>` in flowchart labels, double-quoted labels whenever parentheses/arrows/colons appear) and pass `scripts/lint_mermaid.py`.

## Deliverable Header

```markdown
# System Architecture Documentation

**Generated:** YYYY-MM-DD  
**Skill:** `mermaid-architecture`  
**Source:** `file_a.py`, `file_b.py`  
**Framework:** [detected framework(s)]  
**Pattern:** [Supervisor/Worker | Pipeline | ReAct | GroupChat | Swarm | Graph | Custom]

> Partial analysis — Missing files: [list]. Nodes marked `?` are inferred and connected with dashed edges. *(Include only when source is incomplete.)*

## System Inventory
| Category | Count | Names |
|---|---|---|
| Agents | N | ... |
| Tools | N | ... |
| Models | N | ... |
| State Fields | N | ... |
| External APIs | N | ... |
| Memory / Persistence | type | ... |

## Architecture Summary
[2–3 sentences describing system purpose, primary pattern, and key architectural trade-off.]

## Diagram Index
| # | Type | Title | Key Question Answered |
|---|---|---|---|
| 1 | Architecture | System Overview | What exists and how is it connected? |
| 2 | Sequence | Primary Runtime Flow | What happens step by step at runtime? |
| 3 | Flow | Routing & Control Logic | How do routing, loops, and termination work? |
```

## Per-Diagram Section Format

```markdown
### Diagram N — [Type]: [Specific Title]

> **Cross-ref:** [Relationship to other diagrams]  
> **Derived from:** `filename.py` · `symbol()` · lines N–M

```python
# 10–25 lines of decision-critical source excerpt
```

```mermaid
...
```

> **Reading guide:** [What non-obvious architectural insight this diagram reveals.]  
> **Inferences:** [Every dashed edge or `?` node, or "All relationships explicit in source."]
```

## Diagram 1: System Architecture

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6','primaryTextColor': '#1A237E','primaryBorderColor': '#3949AB','lineColor': '#546E7A','secondaryColor': '#E3F2FD','tertiaryColor': '#F3E5F5','background': '#FAFAFA','fontSize': '14px'}}}%%
flowchart TB
    classDef agent        fill:#E8EAF6,stroke:#3949AB,stroke-width:1.5px,color:#1A237E,font-weight:bold
    classDef orchestrator fill:#E3F2FD,stroke:#1565C0,stroke-width:2px,color:#0D47A1,font-weight:bold
    classDef tool         fill:#E8F5E9,stroke:#2E7D32,stroke-width:1px,color:#1B5E20
    classDef external     fill:#FFF3E0,stroke:#E65100,stroke-width:1px,color:#BF360C,stroke-dasharray:4 2
    classDef storage      fill:#F3E5F5,stroke:#6A1B9A,stroke-width:1px,color:#4A148C
    classDef human        fill:#FCE4EC,stroke:#880E4F,stroke-width:1px,color:#880E4F

    User(["User"]):::human

    subgraph Orchestration["Orchestration Layer"]
        ORCH["supervisor_agent<br/>routes to workers<br/>Model: primary-llm"]:::orchestrator
    end

    subgraph Agents["Worker Agents"]
        A1["researcher_agent<br/>search + synthesis"]:::agent
        A2["coder_agent<br/>implementation"]:::agent
    end

    subgraph Tools["Tools"]
        T1["web_search<br/>search(query) -> Results"]:::tool
        T2["code_runner<br/>execute(code) -> str"]:::tool
    end

    subgraph External["External APIs"]
        EXT1["Search API"]:::external
        EXT2["LLM Provider API"]:::external
    end

    subgraph Storage["State & Memory"]
        STATE[("AgentState<br/>Checkpointer")]:::storage
    end

    User -->|"invoke(messages)"| ORCH
    ORCH -->|"route: researcher"| A1
    ORCH -->|"route: coder"| A2
    ORCH -->|"route: FINISH"| END_NODE(["__end__"])
    A1 -->|"tool_call"| T1
    A2 -->|"tool_call"| T2
    T1 -->|"HTTPS GET"| EXT1
    ORCH -.->|"read/write"| STATE
    ORCH -.->|"inference"| EXT2
    A1 -->|"return to supervisor"| ORCH
    A2 -->|"return to supervisor"| ORCH
```

## Diagram 2: Sequence — Primary Flow

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'actorBkg': '#E8EAF6','actorBorder': '#3949AB','actorTextColor': '#1A237E','activationBkgColor': '#E3F2FD','activationBorderColor': '#1565C0','noteBkgColor': '#FFFDE7','noteBorderColor': '#F57F17','signalColor': '#546E7A','signalTextColor': '#263238','fontSize': '13px'}}}%%
sequenceDiagram
    autonumber
    actor User
    participant ORCH as supervisor_agent
    participant A1 as researcher_agent
    participant LLM as "LLM Service"
    participant TOOL as web_search
    participant STATE as AgentState

    User->>+ORCH: invoke(messages)
    ORCH->>STATE: get_tuple(thread_id)

    rect rgb(232, 234, 246)
        Note over ORCH,LLM: Supervisor routing decision
        ORCH->>+LLM: system_prompt + messages
        LLM-->>-ORCH: tool_call(next="researcher")
    end

    ORCH->>+A1: dispatch(researcher)
    Note right of ORCH: State shared via\nAgentState checkpointer

    loop ReAct loop (max_iterations=10)
        A1->>+LLM: prompt + scratchpad
        LLM-->>-A1: Action: web_search(query)
        A1->>+TOOL: search(query)
        TOOL-->>-A1: ToolMessage(results)
        A1->>A1: append observation
    end

    A1-->>-ORCH: update(messages)
    ORCH->>STATE: put_tuple(thread_id)
    ORCH-->>-User: final response
```

## Diagram 3: Routing & Control Flow

```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E3F2FD','primaryTextColor': '#0D47A1','primaryBorderColor': '#1565C0','lineColor': '#546E7A','background': '#FAFAFA'}}}%%
flowchart TD
    classDef decision fill:#FFF3E0,stroke:#E65100,color:#BF360C,font-weight:bold
    classDef process  fill:#E8EAF6,stroke:#3949AB,color:#1A237E
    classDef terminal fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20,font-weight:bold
    classDef error    fill:#FFEBEE,stroke:#C62828,color:#B71C1C,stroke-dasharray:3 2

    START(["User Input"]):::terminal --> INIT["Init AgentState"]:::process
    INIT --> SUP{"route_to_worker(state)"}:::decision

    SUP -->|"next == researcher"| A1["researcher_agent"]:::process
    SUP -->|"next == coder"| A2["coder_agent"]:::process
    SUP -->|"FINISH"| DONE(["Return final state"]):::terminal

    A1 --> RETRY{"retry_count < max_retries?"}:::decision
    RETRY -->|"yes"| A1
    RETRY -->|"no"| ERR["error_handler"]:::error
    ERR --> SUP
    A2 --> SUP
```

## Optional Diagrams (4–8)

### Diagram 4: Class / Schema Hierarchy
```mermaid
%%{init: {'theme': 'base'}}%%
classDiagram
    class AgentState {
        <<TypedDict>>
        +list~AnyMessage~ messages
        +str next
        +int retry_count
        +Optional~str~ error
    }
    class BaseAgent {
        <<abstract>>
        +str name
        +run(state: AgentState) Command*
    }
    BaseAgent <|-- SupervisorAgent
    BaseAgent <|-- WorkerAgent
    SupervisorAgent "1" --> "1..*" BaseAgent : delegates to
```

### Diagram 5: Data / State Transformation
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart LR
    classDef schema fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef io     fill:#FFF3E0,stroke:#E65100,color:#BF360C

    IN["HumanMessage<br/>content: str"]:::io
    STATE["AgentState<br/>messages: add_messages<br/>next: str"]:::schema
    AI["AIMessage<br/>tool_calls: list"]:::schema
    TOOL["ToolMessage<br/>tool_call_id: str"]:::schema
    OUT["Final Output<br/>messages[-1].content"]:::io

    IN -->|"invoke()"| STATE
    STATE -->|"prompt context"| AI
    AI -->|"dispatch"| TOOL
    TOOL -->|"append"| STATE
    STATE -->|"__end__"| OUT
```

### Diagram 6: Parallel / Concurrent Execution
```mermaid
%%{init: {'theme': 'base'}}%%
sequenceDiagram
    autonumber
    participant ORCH as Orchestrator
    participant A1 as worker_a
    participant A2 as worker_b

    ORCH->>ORCH: fan_out(tasks)
    par Parallel branches
        ORCH->>+A1: invoke(task_a)
    and
        ORCH->>+A2: invoke(task_b)
    end
    A1-->>-ORCH: result_a
    A2-->>-ORCH: result_b
    ORCH->>ORCH: aggregate(results)
```

### Diagram 7: Error & Recovery Flow
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#FFEBEE','primaryBorderColor': '#C62828','primaryTextColor': '#B71C1C','lineColor': '#B71C1C'}}}%%
flowchart TD
    classDef err    fill:#FFEBEE,stroke:#C62828,color:#B71C1C
    classDef ok     fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20
    classDef decide fill:#FFF3E0,stroke:#E65100,color:#BF360C

    CALL["Tool / Agent Call"]:::ok --> RES{"Response valid?"}:::decide
    RES -->|"success"| HAPPY["Continue flow"]:::ok
    RES -->|"exception / 4xx-5xx"| ERR1{"retry_count < max_retries?"}:::decide
    ERR1 -->|"yes"| BACKOFF["Exponential backoff<br/>sleep 2^n s"]:::err
    BACKOFF --> CALL
    ERR1 -->|"no"| FALLBACK["fallback_agent<br/>record state.error"]:::err
    FALLBACK --> END_ERR(["Return partial result"]):::err
```

### Diagram 8: Memory & Persistence Lifecycle
```mermaid
%%{init: {'theme': 'base'}}%%
sequenceDiagram
    autonumber
    participant APP as Application
    participant GRAPH as StateGraph
    participant CKPT as "Checkpointer\n(SqliteSaver)"
    participant VS as VectorStore

    APP->>+GRAPH: invoke(input, thread_id)
    GRAPH->>CKPT: get_tuple(thread_id)
    CKPT-->>GRAPH: AgentState or None
    GRAPH->>+VS: similarity_search(query, k=5)
    VS-->>-GRAPH: top-k passages
    GRAPH->>GRAPH: execute nodes
    GRAPH->>CKPT: put_tuple(thread_id, new_state)
    GRAPH-->>-APP: final state
```

## C4 Layering Templates (Systems > 15 Components)

### C4 L1 — Context (5–8 Nodes Max)
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6','primaryTextColor': '#1A237E','primaryBorderColor': '#3949AB','lineColor': '#546E7A','fontSize': '14px'}}}%%
flowchart TB
    classDef system   fill:#1565C0,stroke:#0D47A1,stroke-width:2px,color:#FFFFFF,font-weight:bold
    classDef external fill:#FFF3E0,stroke:#E65100,stroke-width:1px,color:#BF360C,stroke-dasharray:4 2
    classDef human    fill:#FCE4EC,stroke:#880E4F,stroke-width:1px,color:#880E4F

    USER(["End User"]):::human
    SYS["Multi-Agent Platform<br/>4 agents, 2 tools"]:::system
    EXT1["LLM Provider API"]:::external
    EXT2["External Ticketing API"]:::external

    USER -->|"queries"| SYS
    SYS -->|"inference"| EXT1
    SYS -->|"ticket CRUD"| EXT2
    SYS -->|"responses"| USER
```

### C4 L2 — Container
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6','primaryTextColor': '#1A237E','primaryBorderColor': '#3949AB','lineColor': '#546E7A','fontSize': '14px'}}}%%
flowchart TB
    classDef container fill:#E3F2FD,stroke:#1565C0,stroke-width:2px,color:#0D47A1,font-weight:bold
    classDef storage   fill:#F3E5F5,stroke:#6A1B9A,stroke-width:1px,color:#4A148C

    subgraph System["Multi-Agent Platform"]
        ORCH["Orchestration Container<br/>routing + policy"]:::container
        WORKERS["Worker Pool Container<br/>specialized agents"]:::container
        TOOLS["Tool Adapter Container<br/>external integrations"]:::container
        STATE[("State & Memory Store<br/>Checkpointer + VectorDB")]:::storage
    end

    ORCH -->|"dispatch"| WORKERS
    WORKERS -->|"invoke"| TOOLS
    ORCH -.->|"checkpoint"| STATE
    WORKERS -.->|"retrieve"| STATE
```

### C4 L3 — Component
Expand a single L2 container (e.g., `Workers` or `Orchestration`) into its concrete modules, classes, and tools, keeping total nodes `<= 30`.

## Architectural Notes & Risks Template

```markdown
## Architectural Notes & Risks

### Strengths
- [Observed code strength with file reference]

### Risks & Anti-Patterns Found
| Risk | Severity | Location | Recommendation |
|---|---|---|---|
| Missing iteration cap | High | `agent.py:42` | Add `max_iterations` / `recursion_limit` guard |

### Assumptions & Inferences
- [Explicit list of inferred edges or missing files]
```
