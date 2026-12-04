# Agent & Platform Framework Patterns Reference

Match source code against these **identifying markers** before selecting a template. Never guess the framework. All templates use clean `flowchart` syntax, `<br/>` line breaks, and double-quoted labels.

## 1. LangGraph
- **Markers:** `StateGraph`, `add_node`, `add_edge`, `add_conditional_edges`, `compile`, `TypedDict`, `add_messages`, `Command(goto=...)`, `Send(...)`, `MemorySaver`, `SqliteSaver`, `interrupt`.
- **Template:**
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6','primaryTextColor': '#1A237E','primaryBorderColor': '#3949AB','lineColor': '#546E7A','fontSize': '14px'}}}%%
flowchart TB
    classDef agent    fill:#E8EAF6,stroke:#3949AB,stroke-width:1.5px,color:#1A237E,font-weight:bold
    classDef storage  fill:#F3E5F5,stroke:#6A1B9A,stroke-width:1px,color:#4A148C
    classDef terminal fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20,font-weight:bold
    classDef decision fill:#FFF3E0,stroke:#E65100,color:#BF360C,font-weight:bold

    START(["__start__"]):::terminal --> NODE1["node_function<br/>first step"]:::agent
    NODE1 --> COND{"router_fn(state)"}:::decision
    COND -->|"route_a"| NODE2["node_a"]:::agent
    COND -->|"route_b"| NODE3["node_b"]:::agent
    NODE2 --> DONE(["__end__"]):::terminal
    NODE3 --> DONE
    STATE[("AgentState<br/>TypedDict + reducers")]:::storage
    STATE -.->|"read/write each step"| NODE1
```

## 2. AutoGen / AG2
- **Markers:** `ConversableAgent`, `UserProxyAgent`, `AssistantAgent`, `GroupChat`, `GroupChatManager`, `initiate_chat`, `register_function`, `is_termination_msg`, `human_input_mode`.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart TB
    classDef manager fill:#E3F2FD,stroke:#1565C0,stroke-width:2px,color:#0D47A1,font-weight:bold
    classDef agent   fill:#E8EAF6,stroke:#3949AB,color:#1A237E,font-weight:bold
    classDef proxy   fill:#FCE4EC,stroke:#880E4F,color:#880E4F
    classDef tool    fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20

    subgraph GroupChat["AutoGen GroupChat"]
        MGR["GroupChatManager<br/>speaker selection"]:::manager
        UA["UserProxyAgent<br/>human_input_mode"]:::proxy
        AA1["AssistantAgent<br/>coder"]:::agent
        AA2["AssistantAgent<br/>critic"]:::agent
    end
    TOOLS["registered functions"]:::tool

    UA -->|"initiate_chat(msg)"| MGR
    MGR -->|"select_speaker: AA1"| AA1
    MGR -->|"select_speaker: AA2"| AA2
    AA1 -->|"function_call"| TOOLS
    TOOLS -->|"tool result"| UA
```

## 3. CrewAI
- **Markers:** `Agent(role=, goal=, backstory=)`, `Task(description=, expected_output=, agent=)`, `Crew(agents=, tasks=, process=)`, `Process.sequential`, `Process.hierarchical`, `@tool`, `crew.kickoff()`.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart TB
    classDef agent fill:#E8EAF6,stroke:#3949AB,color:#1A237E,font-weight:bold
    classDef task  fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef tool  fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20

    subgraph Crew["Crew — Process: sequential"]
        A1["researcher_agent<br/>role: Researcher"]:::agent
        A2["writer_agent<br/>role: Writer"]:::agent
        T1["research_task"]:::task
        T2["write_task"]:::task
    end
    TOOLS["@tool functions"]:::tool

    KICK(["kickoff(inputs)"]) --> T1
    T1 --> A1
    A1 --> TOOLS
    T1 -->|"output as context"| T2
    T2 --> A2
    T2 --> OUT(["Final Answer"])
```

## 4. Pydantic AI
- **Markers:** `Agent(model=, system_prompt=, output_type=)` or `result_type=`, `@agent.tool`, `@agent.tool_plain`, `RunContext`, `agent.run()`, `agent.run_sync()`, `ModelRetry`, `result_validators`.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart TB
    classDef agent    fill:#E8EAF6,stroke:#3949AB,stroke-width:1.5px,color:#1A237E,font-weight:bold
    classDef tool     fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20
    classDef schema   fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef external fill:#FFF3E0,stroke:#E65100,color:#BF360C,stroke-dasharray:4 2

    subgraph PydanticAgent["Pydantic AI Agent"]
        AG["my_agent<br/>Agent[Deps, Output]"]:::agent
        TOOL1["@agent.tool<br/>get_data(ctx, query)"]:::tool
        VALID["output_validator"]:::schema
    end
    RESULT["Typed Output Model"]:::schema
    EXT["External API"]:::external

    User(["Caller"]) -->|"agent.run(prompt, deps)"| AG
    AG -->|"tool_call"| TOOL1
    TOOL1 -->|"ctx.deps.client"| EXT
    AG -->|"validate"| VALID
    VALID -->|"ModelRetry"| AG
    VALID --> RESULT
```

## 5. DSPy
- **Markers:** `dspy.configure(lm=)`, `dspy.Signature`, `dspy.Predict`, `dspy.ChainOfThought`, `dspy.ReAct`, `dspy.Module`, `self.forward()`, `BootstrapFewShot`, `MIPROv2`, `dspy.teleprompt`.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart LR
    classDef pred fill:#EDE7F6,stroke:#512DA8,color:#311B92
    classDef sig  fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef opt  fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20

    subgraph Pipeline["dspy.Module.forward()"]
        P1["Retrieve(k=5)<br/>Question -> Context"]:::pred
        P2["ChainOfThought<br/>Context, Question -> Answer"]:::pred
    end
    OPT["Optimizer<br/>BootstrapFewShot / MIPROv2"]:::opt
    SIG["dspy.Signature"]:::sig

    User(["Query"]) --> P1
    P1 -->|"passages"| P2
    P2 -->|"Prediction"| User
    OPT -.->|"compiled demos"| P2
    SIG -.->|"field spec"| P2
```

## 6. Semantic Kernel
- **Markers:** `Kernel()`, `kernel.add_plugin`, `kernel.add_service`, `@kernel_function`, `KernelFunction`, `ChatCompletionAgent`, `AgentGroupChat`, `KernelArguments`, `FunctionChoiceBehavior`.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart TB
    classDef kernel fill:#E3F2FD,stroke:#1565C0,stroke-width:2px,color:#0D47A1,font-weight:bold
    classDef agent  fill:#E8EAF6,stroke:#3949AB,color:#1A237E,font-weight:bold
    classDef fn     fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20

    KERNEL["Kernel<br/>Services + Plugins"]:::kernel
    subgraph GroupChat["AgentGroupChat"]
        A1["ChatCompletionAgent<br/>Researcher"]:::agent
        A2["ChatCompletionAgent<br/>Critic"]:::agent
    end
    F1["@kernel_function<br/>SearchPlugin.search(q)"]:::fn

    User(["User"]) -->|"group_chat.invoke()"| A1
    A1 -->|"FunctionChoiceBehavior.Auto()"| F1
    A1 -->|"reply"| A2
    A2 -->|"feedback"| A1
    KERNEL -.->|"DI services"| A1
    KERNEL -.->|"DI services"| A2
```

## 7. LlamaIndex Agents
- **Markers:** `FunctionCallingAgent`, `ReActAgent`, `AgentWorkflow`, `AgentRunner`, `QueryEngineTool`, `FunctionTool`, `from_tools()`, `agent.chat()`, `VectorStoreIndex`.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart TB
    classDef agent  fill:#E8EAF6,stroke:#3949AB,stroke-width:1.5px,color:#1A237E,font-weight:bold
    classDef tool   fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20
    classDef engine fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef store  fill:#FFF3E0,stroke:#E65100,color:#BF360C

    AG["FunctionCallingAgent"]:::agent
    T1["QueryEngineTool<br/>doc_search"]:::tool
    T2["FunctionTool<br/>custom_fn"]:::tool
    QE["VectorIndexQueryEngine"]:::engine
    VS[("VectorStoreIndex")]:::store

    User(["User"]) -->|"agent.chat(msg)"| AG
    AG -->|"tool_call"| T1
    AG -->|"tool_call"| T2
    T1 --> QE
    QE -->|"query"| VS
```

## 8. OpenAI Swarm / Handoff
- **Markers:** `Swarm()`, `client.run()`, `Agent(name=, instructions=, functions=)`, `transfer_to_*` handoff functions, `ContextVariables`, `Result(agent=, context_variables=)` (or OpenAI Agents SDK `handoffs=[...]`).
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
sequenceDiagram
    autonumber
    actor User
    participant RUN as "Swarm Runner"
    participant TRIAGE as triage_agent
    participant SPEC as specialist_agent

    User->>+RUN: run(agent=triage_agent, messages)
    RUN->>+TRIAGE: invoke(context_variables)
    TRIAGE-->>-RUN: transfer_to_specialist()
    RUN->>+SPEC: invoke(context_variables)
    SPEC-->>-RUN: final response
    RUN-->>-User: Result(messages, agent)
```

## 9. Custom ReAct Loop
- **Markers:** Thought/Action/Observation prompt loop, `while iteration < max_iterations`, `parse_action`, `execute_tool`, scratchpad list.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart TD
    classDef process  fill:#E8EAF6,stroke:#3949AB,color:#1A237E
    classDef decision fill:#FFF3E0,stroke:#E65100,color:#BF360C,font-weight:bold
    classDef terminal fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20,font-weight:bold
    classDef error    fill:#FFEBEE,stroke:#C62828,color:#B71C1C

    START(["User Query"]):::terminal --> THINK["Thought<br/>LLM next action"]:::process
    THINK --> ACT{"Action type?"}:::decision
    ACT -->|"final_answer"| DONE(["Return answer"]):::terminal
    ACT -->|"tool_call"| TOOL["execute_tool(name, args)"]:::process
    TOOL --> CHECK{"iteration < max_iterations?"}:::decision
    CHECK -->|"yes"| THINK
    CHECK -->|"no"| ERR["MaxIterationsError"]:::error
```

## 10. RAG Pipeline
- **Markers:** `TextSplitter`, `embed`, `similarity_search`, `vectorstore`, `retriever`, `create_retrieval_chain`, hybrid/reranker step.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart TD
    classDef process fill:#E8EAF6,stroke:#3949AB,color:#1A237E
    classDef storage fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef io      fill:#FFF3E0,stroke:#E65100,color:#BF360C

    subgraph Ingestion["Ingestion Pipeline"]
        DOCS["Source Docs"]:::io --> SPLIT["Chunker"]:::process
        SPLIT --> EMB1["Embedding Model"]:::process
        EMB1 --> VS[("VectorStore")]:::storage
    end
    subgraph Query["Online Query Pipeline"]
        Q(["User Query"]):::io --> EMB2["Embedding Model"]:::process
        EMB2 --> RET["Retriever(k=5)"]:::process
        VS -->|"ANN search"| RET
        RET --> LLM["LLM + Grounded Prompt"]:::process
        LLM --> ANS(["Answer + Citations"]):::io
    end
```

## 11. Human-in-the-Loop (HITL)
- **Markers:** `interrupt()`, `interrupt_before`, `interrupt_after`, `human_approval`, `update_state`, approval webhook/callback.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
sequenceDiagram
    autonumber
    actor Human
    participant ORCH as Orchestrator
    participant AGENT as Agent
    participant TOOL as "Sensitive Tool"

    Human->>+ORCH: invoke(input, thread_id)
    ORCH->>+AGENT: propose action
    AGENT-->>-ORCH: proposed tool_call
    ORCH-->>-Human: interrupt — request approval
    alt Approved
        Human->>+ORCH: resume(thread_id)
        ORCH->>+TOOL: execute action
        TOOL-->>-ORCH: result
        ORCH-->>-Human: final output
    else Rejected with feedback
        Human->>+ORCH: update_state(feedback)
        ORCH->>+AGENT: revise proposal
        AGENT-->>-ORCH: updated plan
        ORCH-->>-Human: request re-approval
    end
```

## 12. Streaming Agents
- **Markers:** `astream()`, `astream_events()`, `AsyncIterator`, `StreamingResponse`, `text/event-stream`, `stream_mode="messages"`.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
sequenceDiagram
    autonumber
    actor Client
    participant API as "SSE Endpoint"
    participant GRAPH as "Agent Runner"
    participant LLM as "Streaming LLM"

    Client->>+API: GET /stream
    API->>+GRAPH: astream_events(input)
    GRAPH->>+LLM: invoke(streaming=True)
    loop Token stream
        LLM-->>GRAPH: token chunk
        GRAPH-->>API: stream event
        API-->>Client: SSE data frame
    end
    LLM-->>-GRAPH: complete message
    GRAPH-->>-API: run complete
    API-->>-Client: done event
```

## 13. Structured Output & Tool Calling
- **Markers:** `with_structured_output(Schema)`, `bind_tools(tools)`, `tool_calls`, `ToolMessage`, `response_format`, JSON schema validation.
- **Template:**
```mermaid
%%{init: {'theme': 'base'}}%%
flowchart TD
    classDef process  fill:#E8EAF6,stroke:#3949AB,color:#1A237E
    classDef schema   fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef decision fill:#FFF3E0,stroke:#E65100,color:#BF360C,font-weight:bold
    classDef terminal fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20,font-weight:bold

    PROMPT["Prompt + Tool Schemas"]:::process --> LLM["LLM.bind_tools()"]:::process
    LLM --> PARSE{"Response type?"}:::decision
    PARSE -->|"tool_calls"| EXEC["Execute Tools<br/>emit ToolMessage"]:::process
    EXEC -->|"append"| PROMPT
    PARSE -->|"structured"| STRUCT["Validated Schema Model"]:::schema
    PARSE -->|"text"| TEXT(["Final Text Response"]):::terminal
```

## 14. Microsoft Agent Framework
- **Markers:** `agent_framework` (Python) / `Microsoft.Agents.AI` (.NET), `ChatAgent`, `WorkflowBuilder`, `Executor`, `@handler`, `WorkflowContext`, `AgentThread`, `MagenticBuilder`, `ConcurrentBuilder`, `SequentialBuilder`, `HandoffBuilder`, `HostedMCPTool`, `AzureOpenAIChatClient` / `OpenAIChatClient`.
- **Template:**
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6','primaryTextColor': '#1A237E','primaryBorderColor': '#3949AB','lineColor': '#546E7A','fontSize': '14px'}}}%%
flowchart TB
    classDef orchestrator fill:#E3F2FD,stroke:#1565C0,stroke-width:2px,color:#0D47A1,font-weight:bold
    classDef agent        fill:#E8EAF6,stroke:#3949AB,stroke-width:1.5px,color:#1A237E,font-weight:bold
    classDef tool         fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20
    classDef storage      fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef external     fill:#FFF3E0,stroke:#E65100,color:#BF360C,stroke-dasharray:4 2

    subgraph Workflow["WorkflowBuilder Graph"]
        ORCH["Orchestrator / Router<br/>Sequential · Concurrent · Handoff"]:::orchestrator
        AG1["ChatAgent<br/>Planner"]:::agent
        AG2["ChatAgent<br/>Executor"]:::agent
    end
    MCP["HostedMCPTool / Function Tools"]:::tool
    THREAD[("AgentThread +<br/>CheckpointStorage")]:::storage
    CLIENT["AzureOpenAIChatClient"]:::external

    User(["Caller"]) -->|"workflow.run(input)"| ORCH
    ORCH -->|"WorkflowContext.send_message()"| AG1
    AG1 -->|"handoff / edge"| AG2
    AG2 -->|"tool invoke"| MCP
    AG1 -.->|"thread state"| THREAD
    AG2 -.->|"thread state"| THREAD
    AG1 -.->|"chat completion"| CLIENT
    AG2 -.->|"chat completion"| CLIENT
```

## 15. Sōgō `platform/graph/graph.yaml`
- **Markers:** `platform/graph/graph.yaml`, `start:`, `nodes: {id: {agent: ...}}`, `edges:`, conditional review loops (`pass: done`, `fail: implementation`), `agents/<name>/agent.yaml`, `platform/manifests/agents.yaml`, `skills/` + `adapters/<harness>/sync.py`.
- **Template:**
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6','primaryTextColor': '#1A237E','primaryBorderColor': '#3949AB','lineColor': '#546E7A','fontSize': '14px'}}}%%
flowchart LR
    classDef agent    fill:#E8EAF6,stroke:#3949AB,stroke-width:1.5px,color:#1A237E,font-weight:bold
    classDef decision fill:#FFF3E0,stroke:#E65100,color:#BF360C,font-weight:bold
    classDef terminal fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20,font-weight:bold
    classDef storage  fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C

    subgraph SogoGraph["platform/graph/graph.yaml"]
        PLAN["planner<br/>agent: planner"]:::agent
        RES["research<br/>agent: researcher"]:::agent
        IMPL["implementation<br/>agent: coder"]:::agent
        REV{"review<br/>agent: reviewer"}:::decision
        DONE(["done"]):::terminal
    end
    MAN[("Canonical Artifacts<br/>skills/ · agents/ · policies/")]:::storage

    PLAN -->|"edge"| RES
    RES -->|"edge"| IMPL
    IMPL -->|"edge"| REV
    REV -->|"pass"| DONE
    REV -->|"fail"| IMPL
    MAN -.->|"projected via adapters/"| PLAN
    MAN -.->|"projected via adapters/"| IMPL
```

## 16. Databricks Agent Framework & Lakeflow
- **Markers:** `mlflow.pyfunc.ResponsesAgent` / `ChatAgent`, `databricks.agents.deploy`, `VectorSearchClient`, `UCFunctionToolkit` (Unity Catalog functions), `databricks-langchain` / `ChatDatabricks`, `mlflow.evaluate`, Lakeflow Declarative Pipelines (`@dlt.table` / `dp.table`, `dp.materialized_view`), Lakeflow Jobs (`jobs.yaml` / Databricks Asset Bundles `databricks.yml`).
- **Template:**
```mermaid
%%{init: {'theme': 'base', 'themeVariables': {'primaryColor': '#E8EAF6','primaryTextColor': '#1A237E','primaryBorderColor': '#3949AB','lineColor': '#546E7A','fontSize': '14px'}}}%%
flowchart TB
    classDef orchestrator fill:#E3F2FD,stroke:#1565C0,stroke-width:2px,color:#0D47A1,font-weight:bold
    classDef agent        fill:#E8EAF6,stroke:#3949AB,stroke-width:1.5px,color:#1A237E,font-weight:bold
    classDef tool         fill:#E8F5E9,stroke:#2E7D32,color:#1B5E20
    classDef storage      fill:#F3E5F5,stroke:#6A1B9A,color:#4A148C
    classDef external     fill:#FFF3E0,stroke:#E65100,color:#BF360C,stroke-dasharray:4 2

    subgraph Lakeflow["Lakeflow Data & Indexing Pipeline"]
        BRONZE[("Unity Catalog<br/>Bronze / Silver / Gold")]:::storage
        VS[("Mosaic AI<br/>Vector Search Index")]:::storage
        BRONZE -->|"Lakeflow Declarative Pipeline"| VS
    end

    subgraph AgentServing["Mosaic AI Agent Framework (Model Serving)"]
        AGENT["ResponsesAgent / ChatAgent<br/>MLflow Tracing + Guardrails"]:::agent
        UC_TOOLS["UCFunctionToolkit<br/>Governed SQL & Python Tools"]:::tool
        FM["Foundation Model API<br/>ChatDatabricks"]:::external
    end

    EVAL["MLflow Evaluation +<br/>Review App Feedback"]:::orchestrator

    User(["App / User"]) -->|"POST /invocations"| AGENT
    AGENT -->|"retrieval"| VS
    AGENT -->|"tool_call"| UC_TOOLS
    UC_TOOLS -->|"governed query"| BRONZE
    AGENT -.->|"inference"| FM
    AGENT -.->|"traces + metrics"| EVAL
```
