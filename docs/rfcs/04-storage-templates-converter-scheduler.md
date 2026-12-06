# RFC 04: Armazenamento Local (Filesystem-First + SQLite), Templates MiniJinja, Conversor Universal Embutido e Agendador Resiliente

> [!IMPORTANT]
> **Precedência (2026-12-06):** em qualquer divergência, prevalecem a [RFC 07 — Master Blueprint](07-master-blueprint.md) (decisões §1.2, §6.1, §6.1.2 e desvios §6.1.1) e os ADRs [0004](../adrs/0004-cli-split-and-swiftpm-partitioning.md)–[0008](../adrs/0008-hybrid-calendar-integration.md). Os achados desta RFC e a errata pendente estão em [`validation-and-improvements.md`](validation-and-improvements.md). O `kage-core-storage` implementado é a referência do storage: migração `core_storage` v1 (`sessions_fts` sem `session_id`), `SessionStore` com `FinalizedSession`, reindexação de `notes.md`/`summary.md` e `audio.flac` como padrão. O agendador evolui para workflows na RFC 08.

- **Status:** Draft
- **Data:** 2026-12-04
- **Crates / Componentes:** `kage-core-storage`, `kage-core-bus`, `kage-core-cli`, `kage-mod-summarizer`, `kage-mod-converter`, `kage-mod-scheduler`, CLI composta `kage` (Anel Externo, ex.: `crates/modules/kage-ctl` / `apps/cli`)
- **ADRs Relacionados:** [ADR-0001](../adrs/0001-rust-tauri-hexagonal-core.md), [ADR-0002](../adrs/0002-macos-core-audio-tap-and-stealth.md), [ADR-0003](../adrs/0003-self-signed-local-codesign-tcc.md)
- **Documento Mestre:** [Relatório Mestre de Arquitetura](../architecture/00-master-architecture-report.md)
- **Especificação de Origem:** [04-storage-templates-converter-scheduler.prompt.md](04-storage-templates-converter-scheduler.prompt.md)
- **Diagrama Editável (Excalidraw):** Pendente de criação em `docs/architecture/04-storage-pipeline.excalidraw` (a ser gerado antes da transição para `Accepted`).

---

## 1. Contexto, Drivers de Decisão e Fronteira Hexagonal

### 1.1 Declaração do Problema e Decisões a Tomar

O `kage-koe` (影声) é um aplicativo desktop **local-first, zero-bot e stealth** construído em Rust + Tauri v2 (prioridade macOS, com portabilidade para Windows e Linux) para captura de áudio, transcrição híbrida, geração de resumos estruturados, conversão universal de documentos e exportação automatizada.

Após a captura e transcrição em tempo real pelo núcleo do sistema, quatro subsistemas determinam a confiabilidade percebida pelo usuário e a soberania sobre os dados:

1. **Armazenamento e Indexação (`kage-core-storage` + `kage-core-bus`):** Como persistir áudio bruto, transcrições, notas manuais e metadados sem risco de corrupção em quedas de energia/crashes, mantendo arquivos legíveis diretamente pelo usuário (Finder, Obsidian, rsync, Git) e garantindo busca lexical `< 1 ms` + busca semântica local.
2. **Motor de Resumos e Templates (`kage-mod-summarizer`):** Como fundir anotações manuais (`notes.md`) e transcrição (`transcript.txt` / `transcript.json`) com metadados de calendário usando templates editáveis em `minijinja`, respeitando perfis de privacidade e failover do `kage-core-router`.
3. **Conversor Universal Embutido (`kage-mod-converter`):** Como converter Markdown (pós-reunião ou qualquer `.md` avulso) para PDF com tipografia profissional, DOCX, HTML, TXT, SRT e VTT **sem exigir** Pandoc, LaTeX, LibreOffice ou Chromium instalados.
4. **Agendador Resiliente (`kage-mod-scheduler`):** Como executar exportações incrementais periódicas (com *catch-up* após hibernação do computador) para destinos locais ou remotos, tanto com a interface gráfica aberta quanto em modo CLI headless via timers nativos do sistema operacional (`LaunchAgent`, Task Scheduler, `systemd --user`).

### 1.2 Drivers de Decisão e Restrições Invioláveis

- **Regra Arquitetural Inviolável ([AGENTS.md](../../AGENTS.md) e [ADR-0001](../adrs/0001-rust-tauri-hexagonal-core.md)):** Nenhuma crate em `crates/core/*` pode depender de `crates/modules/*`, de Tauri, de UI, de `minijinja`, de `typst`, de `docx-rs` ou de clientes HTTP/S3/SFTP de exportação. O Core deve compilar e passar testes isoladamente via `cargo test -p 'kage-core-*'`.
- **Soberania e Legibilidade dos Dados:** Os dados de reuniões devem ser auditáveis no sistema de arquivos sem ferramentas proprietárias; o SQLite atua como índice, catálogo relacional, armazenamento vetorial e fila durável — nunca como único repositório opaco do áudio ou das notas em texto.
- **Persistência Anti-Perda:** O áudio bruto e os segmentos de transcrição devem ser gravados incrementalmente em disco com semântica atômica *antes* de qualquer chamada a STT, LLM ou exportador.
- **Portabilidade Dual (`Installed` vs. `Portable`):** Tudo deve funcionar tanto em `/Applications/KageKoe.app` (`~/Meetings/`) quanto em execução portátil isolada via `KAGE_KOE_DATA_DIR` ou arquivo marcador `portable.mode`.
- **Zero Dependências Externas Pesadas no Conversor:** O binário deve produzir PDFs e DOCXs em espaço de usuário puro (Pure Rust) com fontes embarcadas, mantendo tamanho compacto e latência na casa de dezenas de milissegundos.
- **Segurança de Credenciais e Privacidade:** Segredos de provedores LLM e destinos remotos (S3/R2, SFTP, WebDAV, Webhook) nunca podem ser gravados em texto claro no SQLite, `metadata.json` ou logs; provedores externos devem respeitar `PrivacyProfile::AirGappedLocalOnly`.

### 1.3 Fronteira Hexagonal e Split Obrigatório de CLIs (`kage-core` vs. `kage`)

Um ponto arquitetural crítico precisa ser travado antes da implementação: a separação entre a **CLI do Core (`kage-core`)** e a **CLI Composta do Produto (`kage`)**.

- **`crates/core/kage-core-cli` (binário `kage-core` — Anel Interno):**
  - Depende exclusivamente de `crates/core/*` (`kage-core-audio`, `kage-core-bus`, `kage-core-vad`, `kage-core-router`, `kage-core-stt`, `kage-core-diarization`, `kage-core-storage`).
  - Executa **apenas** operações do Core: `record`, `transcribe`, `sessions`, `search`, `status` e `doctor`.
  - **Não** importa `kage-mod-summarizer`, `kage-mod-converter` nem `kage-mod-scheduler`, pois fazê-lo violaria `cargo test -p 'kage-core-*'` e acoplaria Typst, MiniJinja, `docx-rs` e SDKs de exportação ao Anel Interno.
- **CLI Composta do Anel Externo (`crates/modules/kage-ctl` ou `apps/cli`, binário `kage`):**
  - Vive no Anel Externo, compondo o Core (`kage-core-storage`, `kage-core-bus`, `kage-core-router`) com os módulos (`kage-mod-summarizer`, `kage-mod-converter`, `kage-mod-scheduler`).
  - Expõe os comandos completos de orquestração headless: `run-scheduled-exports`, `summarize`, `convert`, `schedule` e `install-scheduler-timer` (além de poder delegar/expor os subcomandos do Core).
  - É o binário invocado pelos timers nativos do sistema operacional (`LaunchAgent` no macOS, Task Scheduler no Windows e `systemd --user` no Linux).

> [!IMPORTANT]
> **Reconciliação Obrigatória de Stub Existente (`crates/core/kage-core-cli/src/main.rs`):**
> Atualmente, o arquivo [`crates/core/kage-core-cli/src/main.rs`](../../crates/core/kage-core-cli/src/main.rs#L1-L25) contém texto placeholder nos comentários de módulo (linhas 3–4) e na linha 24 (`"Comandos planejados: record | transcribe | sessions | run-scheduled-exports"`) atribuindo `run-scheduled-exports` ao binário `kage-core`. Na fase de implementação desta RFC, esse texto deve ser corrigido em `kage-core-cli` para refletir apenas os comandos do Core (`record | transcribe | sessions | search | status | doctor`), movendo `run-scheduled-exports` para o novo binário `kage` do Anel Externo e atualizando as referências equivalentes no Relatório Mestre.

```mermaid
flowchart TD
    subgraph CoreRing ["ANEL INTERNO — crates/core/* (cargo test -p 'kage-core-*')"]
        CA["kage-core-audio (Dual-Track / Mic-Only)"]
        CR["kage-core-router (Circuit Breaker / PrivacyProfile)"]
        CS["kage-core-storage (Filesystem-First + SQLite FTS5/vec + DurableQueue)"]
        CB["kage-core-bus (CoreEvent Pub/Sub)"]
        CCLI["kage-core-cli -> bin: kage-core (record, transcribe, sessions, search)"]

        CA --> CS
        CS --> CB
        CCLI --> CA
        CCLI --> CS
    end

    subgraph OuterRing ["ANEL EXTERNO — crates/modules/* e apps/*"]
        MS["kage-mod-summarizer (MiniJinja + Fusão Granola + Router LLM)"]
        MC["kage-mod-converter (comrak AST -> Typst PDF / docx-rs / HTML / SRT / VTT)"]
        MX["kage-mod-scheduler (Tokio Cron + Catch-Up + SHA-256 + S3/SFTP/WebDAV)"]
        KCTL["CLI Composta -> bin: kage (run-scheduled-exports, convert, summarize)"]
        GUI["apps/desktop (Tauri v2 Stealth Shell)"]
        OST["OS Timers (LaunchAgent / Task Scheduler / systemd --user)"]
    end

    CB -- "SessionCompleted / NotesUpdated" --> MS
    MS -- "SummaryGenerated / summary.md" --> MC
    MS -- "usa CircuitBreaker + PrivacyProfile" --> CR
    MS -- "lê transcript + notes + grava summary" --> CS
    MC -- "lê .md / transcript.json, grava exports" --> CS
    MX -- "consulta sessions/hashes/jobs" --> CS
    MX -- "gera PDF/DOCX sob demanda" --> MC
    OST -- "invoca headless" --> KCTL
    KCTL --> MX
    KCTL --> MC
    KCTL --> MS
    GUI --> CB
    GUI --> MS
    GUI --> MC
    GUI --> MX
```

---

## 2. Comparação de Alternativas

### 2.1 Armazenamento (`kage-core-storage`)

| Critério | Status Quo (Stub Atual) | Alternativa A: SQLite/SQLCipher Monolítico (BLOBs) | Alternativa B: Filesystem-First + Índice SQLite (`WAL` + `FTS5` + `vec0`) **[Recomendada]** |
| :--- | :--- | :--- | :--- |
| **Arquitetura** | Apenas resolução de caminhos (`WorkspacePaths`) e `sanitize_slug` sem banco ou persistência de arquivos. | Todas as gravações, transcrições e Markdown armazenados como linhas/BLOBs dentro de um único `.sqlite`. | Arquivos humanos legíveis em `recordings/YYYY/MM/...` como fonte da verdade + SQLite (`WAL`, `FTS5`, `sqlite-vec`, `durable_jobs`) como índice e fila. |
| **Entrega & Complexidade** | Não funcional para produto. | Baixa complexidade inicial de paths, mas exige FUSE/exportação explícita para qualquer acesso externo. | Complexidade moderada (escrita atômica + reconciliação de startup), porém desacoplada e padrão em apps local-first modernos (Anarlog). |
| **Latência & Escalabilidade** | N/A | Degradação de WAL/vacuum quando BLOBs de áudio somam dezenas de GB; lock de escrita longo. | Buscas FTS5 `< 1 ms`; banco compacto (dezenas de MB); áudio gravado em stream sequencial sem inflar páginas SQLite. |
| **Portabilidade** | `WorkspacePaths` já suporta `Portable`/`Installed`. | Banco único facilita cópia simples, mas fica opaco e frágil a corrupção de um único arquivo gigante. | Pastas abrem nativamente no Finder, Explorer, Obsidian, Syncthing, Time Machine e `rsync`; índice SQLite pode ser reconstruído a partir do disco. |
| **Segurança & Privacidade** | Sem criptografia/controle. | Facilita criptografia monolítica (SQLCipher), porém expõe tudo se montado. | Permissões `0700`/`0600` por diretório/arquivo; compatível com FileVault/BitLocker e futura camada `age`/SQLCipher (RFC 06) por sessão confidencial. |
| **Operação, Migração & Rollback** | Sem migrações. | Migrações com BLOBs grandes exigem espaço 2x em disco durante `VACUUM`. | Migrações SQLite versionadas (`schema_migrations`) afetam só metadados/índices; rollback ou re-indexação não toca nos arquivos originais de áudio e notas. |
| **Teardown & Ownership** | `kage-core-storage`. | Lock-in no formato interno de tabela. | Zero lock-in: apagar `_system/index.sqlite` não apaga nenhuma reunião; o usuário possui 100% dos artefatos em texto e áudio. |

**Decisão Proposta:** **Alternativa B (Filesystem-First + Índice SQLite)** — única opção alinhada ao requisito de transparência, zero-lock-in, integrabilidade com Obsidian e resiliência a falhas sem inflar o banco com BLOBs de mídia.

### 2.2 Conversor Universal (`kage-mod-converter`)

| Critério | Status Quo / Mercado (Pandoc + LaTeX + LibreOffice) | Alternativa A: Chromium Headless (`printToPDF`) + XML OOXML Manual | Alternativa B: Pipeline AST (`comrak`) + `typst`/`typst-pdf` + `docx-rs` em Rust Puro **[Recomendada]** |
| :--- | :--- | :--- | :--- |
| **Arquitetura** | Subprocessos externos (`pandoc`, `xelatex`/`pdflatex`, `soffice`) via `std::process::Command`. | Instanciar Chrome/WebView oculto para PDF + montar arquivos ZIP/XML Word manualmente. | Parsing GFM via `comrak` para `DocumentIr` unificado -> compilação em memória com `typst`/`typst-pdf` (PDF), `docx-rs` (DOCX), HTML, TXT, SRT, VTT. |
| **Tamanho do Binário** | Exige 500 MB–4 GB de ferramentas instaladas no SO do usuário (quebra modo portátil). | ~150–350 MB extras (ou acoplamento frágil ao `WKWebView`/`WebView2` com APIs assíncronas inconsistentes em CLI headless). | ~12–22 MB incrementais no binário (Typst + fontes `Inter`/`JetBrains Mono` + `docx-rs`), **zero** runtime externo e funciona em CLI headless sem display server. |
| **Latência** | 800 ms – 4.000 ms (spawn de processo + boot LaTeX/JVM/LibreOffice). | 400 ms – 1.500 ms (boot de renderer + IPC). | **20–80 ms** em memória para PDFs típicos de atas; `< 15 ms` para DOCX/HTML/SRT/VTT. |
| **Qualidade Tipográfica** | Excelente no LaTeX, inconsistente sem tuning complexo. | Boa com CSS Paged Media, mas quebras de página em tabelas e cabeçalhos repetidos são frágeis. | Tipografia nativa de nível editorial (Typst) com paginação `1 / N`, margens precisas, tabelas multi-página, callouts e renderização determinística entre SOs. |
| **Segurança** | Risco de shell injection/LaTeX `\write18` se input não for isolado. | Superfície de ataque do renderer HTML/JS se Markdown contiver scripts/fetch externo. | `KageTypstWorld` em memória sem rede e sem leitura arbitrária de arquivos; HTML com sanitizador estrito; zero execução de código arbitrário. |
| **Operação, Migração & Rollback** | Falha silenciosa se usuário atualizar SO ou não tiver Pandoc no `PATH`. | Quebra em servidores/Linux headless sem X11/Wayland ou sandbox do Tauri. | 100% autocontido e reproduzível; caso falte algum formato raro (ex.: EPUB/ODT), um adapter opcional de Pandoc pode ser plugado sem afetar o núcleo. |
| **Ownership** | Externo. | Alto custo de manutenção de XML Word manual. | `kage-mod-converter` com backends isolados por trait. |

**Decisão Proposta:** **Alternativa B (Pipeline AST Unificado + Typst Embutido + `docx-rs`)**.

### 2.3 Agendador de Exportações (`kage-mod-scheduler`)

| Critério | Status Quo / Ingênuo (Cron em Memória na UI) | Alternativa A: Daemon Residente 24/7 Próprio | Alternativa B: Tokio Cron + Estado SQLite (`catch-up`) + OS Timers User-Space (`kage run-scheduled-exports`) **[Recomendada]** |
| :--- | :--- | :--- | :--- |
| **Arquitetura** | `tokio::time::interval` dentro do processo Tauri sem persistência de `next_run_at`. | Serviço residente contínuo consumindo RAM mesmo sem gravações nem exportações pendentes. | Estado e histórico persistidos em SQLite (`export_jobs`, `export_runs`, `export_artifact_hashes`); executado pelo loop Tokio quando GUI aberta **ou** sob demanda por `LaunchAgent` / Task Scheduler / `systemd --user` via `kage run-scheduled-exports`. |
| **Confiabilidade pós-hibernação** | Perde execuções se o laptop dormiu no horário do cron ou se o app estava fechado. | Sobrevive ao app GUI fechado, mas consome memória constante e exige watchdog/restart. | **Sobrevive a ambos:** `catch_up_on_wake` detecta janelas perdidas no wakeup ou no próximo disparo do OS timer e executa incrementalmente por hash SHA-256. |
| **Consumo de Recursos & Stealth** | Zero fora do app, porém não roda sem GUI. | Ocupa processo extra permanente em Activity Monitor / `ps`. | Zero processos residentes extras quando a GUI está fechada; o OS timer acorda o `kage`, executa em segundos com lock exclusivo e encerra devolvendo 100% da RAM. |
| **Segurança & Privilégios** | N/A | Frequentemente tenta instalação global/root. | **Zero sudo** para o timer (`~/Library/LaunchAgents`, `schtasks` user scope, `~/.config/systemd/user`); credenciais lidas do cofre do SO via `keyring`. |
| **Migração, Rollback & Teardown** | N/A | Exige desinstalar daemon de sistema. | Remover o timer (`launchctl unload`, `schtasks /Delete`, `systemctl --user disable`) e desativar `enabled = 0` no SQLite realiza teardown limpo sem perda de dados. |
| **Ownership** | `kage-mod-scheduler`. | `kage-mod-scheduler` + infra OS. | `kage-mod-scheduler` (engine) + `kage` (CLI invocada pelo timer). |

**Decisão Proposta:** **Alternativa B (Motor Cron Tokio + Persistência SQLite + Catch-Up + OS Timers User-Space)**.

---

## 3. Especificação Técnica Detalhada

### 3.1 `kage-core-storage`: Layout Filesystem-First, SQLite (`WAL`, `FTS5`, `sqlite-vec`), Escrita Atômica & `kage-core-bus`

#### 3.1.1 Resolução Determinística de Caminhos (`WorkspacePaths`)

Mantém-se integralmente a ordem de precedência já implementada em [`WorkspacePaths::resolve`](../../crates/core/kage-core-storage/src/lib.rs#L49-L69):

1. **Override explícito por variável de ambiente (`KAGE_KOE_DATA_DIR`):** força `RuntimeMode::Portable` apontando `root_dir` para o caminho informado (precedência máxima para testes, CI e instâncias isoladas). *(Nota de compatibilidade: `kage-core-cli` e `kage-koe.example.toml` já usam `KAGE_KOE_DATA_DIR`; manter apenas essa variável evita ambiguidade com o termo genérico `APP_DATA_DIR` do Relatório Mestre).*
2. **Marcador portátil ao lado do executável (`<exe_dir>/portable.mode`):** ativa `RuntimeMode::Portable` usando `<exe_dir>/data` como `root_dir`.
3. **Modo Instalado (`RuntimeMode::Installed`):** usa `default_user_dir` (por padrão `~/Meetings` ou o `storage.workspace_dir` configurado em `kage-koe.local.toml`, enquanto metadados sensíveis de runtime de SO podem residir sob `root_dir/_system/` para manter portabilidade entre máquinas).

Estrutura completa do workspace em disco:

```text
<WorkspaceRoot>/                                      # ~/Meetings/ ou ./data/
├── _system/
│   ├── index.sqlite                                  # Banco principal (WAL + FTS5 + sqlite-vec + filas + schedules)
│   ├── index.sqlite-wal                              # Log WAL transacional (gerenciado pelo SQLite)
│   ├── index.sqlite-shm                              # Memória compartilhada WAL
│   ├── voiceprints/                                  # Embeddings de palestrantes (consumido por kage-core-diarization)
│   ├── templates/
│   │   ├── summaries/                                # Templates editáveis MiniJinja + YAML (.md)
│   │   │   ├── executive-minutes.md
│   │   │   ├── one-on-one.md
│   │   │   ├── technical-adr.md
│   │   │   ├── daily-standup.md
│   │   │   └── discovery.md
│   │   └── pdf/                                      # Temas Typst (.typ)
│   │       ├── executive-clean.typ
│   │       ├── formal-minutes.typ
│   │       ├── technical-spec.typ
│   │       └── minimal.typ
│   ├── models/                                       # Pesos locais (Whisper, Parakeet, Silero VAD, Kokoro)
│   ├── locks/
│   │   └── scheduler.lock                            # Advisory lock exclusivo para execução de exportações
│   ├── cache/
│   │   └── typst-render/                             # Cache opcional de artefatos intermediários efêmeros
│   └── logs/                                         # Logs rotativos de execuções headless (kage-core / kage)
├── recordings/
│   └── YYYY/
│       └── MM/
│           └── YYYY-MM-DD_HH-MM_<slug>/              # Ex.: 2026-12-04_14-00_revisao-arquitetura
│               ├── metadata.json                     # Contrato estruturado canônico da sessão
│               ├── audio.opus                        # Áudio dual-track/mono (ou .wav / .flac)
│               ├── transcript.txt                    # Transcrição humana legível com timestamps e speaker
│               ├── transcript.json                   # Segmentos/palavras, canais físicos, speaker_id, confiança
│               ├── notes.md                          # Anotações manuais do usuário durante a chamada
│               ├── summary.md                        # Resumo ativo gerado por template MiniJinja
│               └── exports/                          # Artefatos derivados (PDF, DOCX, HTML, SRT, VTT, ZIP)
│                   ├── resumo_executivo.pdf
│                   └── resumo_executivo.docx
└── stories/                                          # Projetos do kage-mod-voice-studio (narrativas/briefings)
    └── YYYY-MM-DD_<slug>/
        ├── project.json
        ├── clips/
        └── output.m4b
```

**Regra de Colisão de Diretório de Sessão:**
`WorkspacePaths::session_dir(started_at, slug)` produz `recordings/YYYY/MM/YYYY-MM-DD_HH-MM_<slug>/`. Se duas sessões diferentes iniciarem no mesmo minuto com o mesmo `slug`, `kage-core-storage` verifica se o diretório já contém um `metadata.json` com outro `session_id` e resolve deterministicamente usando sufixo incremental ou prefixo curto do UUID (`YYYY-MM-DD_HH-MM_<slug>_<short_id>`), registrando o `dir_path` real na tabela `sessions`.

#### 3.1.2 Contratos dos Arquivos em Disco (`metadata.json`, `transcript.txt`, `transcript.json`, `notes.md`, `summary.md`)

1. **`metadata.json` (versionado, `schema_version = 1`):**
   ```json
   {
     "schema_version": 1,
     "session_id": "550e8400-e29b-41d4-a716-446655440000",
     "slug": "revisao-arquitetura",
     "title": "Revisão de Arquitetura — Core & Exportação",
     "started_at": "2026-12-04T17:00:00Z",
     "ended_at": "2026-12-04T17:42:18Z",
     "duration_ms": 2538000,
     "capture_mode": "MeetingDualTrack",
     "audio": {
       "filename": "audio.opus",
       "format": "opus",
       "sample_rate_hz": 48000,
       "channels": 2,
       "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
       "recovered_from_crash": false
     },
     "calendar_event_id": "gcal_evt_99182",
     "attendees": ["Miyake", "Ana Silva", "Carlos Mendes"],
     "tags": ["arquitetura", "q4"],
     "language_hint": "pt-BR",
     "speakers": {
       "local_mic": "Miyake",
       "spk_01": "Ana Silva",
       "spk_02": "Carlos Mendes"
     },
     "privacy_profile": "HybridWithLocalFallback",
     "status": "completed"
   }
   ```
2. **`transcript.txt`:** formato plano legível e estável para busca externa/Obsidian/exportação:
   ```text
   # Revisão de Arquitetura — Core & Exportação (2026-12-04 17:00 UTC)

   [00:00:04] Você (Miyake): Vamos revisar o pipeline do conversor Typst hoje.
   [00:00:12] Ana Silva: Fechado. Precisamos garantir fontes embarcadas no binário portátil.
   ```
3. **`transcript.json`:** contém `schema_version`, `session_id`, `speakers` mapeados e array ordenado `segments` espelhando [`TranscriptSegment`](../../crates/core/kage-core-bus/src/lib.rs#L46-L56) (`start_ms`, `end_ms`, `channel`, `speaker_id`, `text`, `is_final`, `provider`, `confidence`) mais lista opcional de `words` com timestamps de palavra para citações exatas no chat e legendas SRT/VTT.
4. **`notes.md`:** texto Markdown livre editado pelo usuário antes/durante/depois da reunião. O Core e os módulos **nunca sobrescrevem** `notes.md` sem ação explícita do usuário.
5. **`summary.md`:** gerado pelo `kage-mod-summarizer` com frontmatter YAML de proveniência (`template_id`, `provider_used`, `source_hash`, `generated_at`). Se o usuário gerar um novo resumo com outro template, a versão anterior pode ser preservada como `exports/summary.<template_id>.<timestamp>.md` ou na tabela `summaries` antes da substituição atômica de `summary.md`.

#### 3.1.3 Arquitetura SQLite (`rusqlite`, WAL, `FTS5 < 1 ms`, `sqlite-vec` e `DurableJobQueue`)

- **Engine e Crates:** `rusqlite` com feature `bundled` (SQLite 3.46+ com FTS5, JSON1, R*Tree nativos e previsibilidade cross-platform sem depender de `libsqlite3.dylib` do SO) + `sqlite-vec` (estaticamente linkado via `sqlite3_auto_extension` na inicialização da conexão).
- **Configuração Obrigatória por Conexão (`PRAGMA`):**
  ```sql
  PRAGMA journal_mode = WAL;          -- Leituras concorrentes sem bloquear escritas
  PRAGMA synchronous = NORMAL;        -- Seguro em WAL e ~5x mais rápido que FULL para metadados/índices
  PRAGMA foreign_keys = ON;           -- Integridade referencial estrita
  PRAGMA busy_timeout = 5000;         -- Evita SQLITE_BUSY espúrio entre GUI e kage CLI
  PRAGMA temp_store = MEMORY;
  PRAGMA cache_size = -16384;         -- 16 MiB de page cache por conexão
  PRAGMA wal_autocheckpoint = 1000;   -- Checkpoint controlado (~4 MiB)
  ```
- **Modelo de Concorrência em Rust (Async Tokio + SQLite):**
  - **1 Writer Ativo Dedicado** (ator em thread bloqueante dedicada via `std::thread` + `tokio::sync::mpsc`/`oneshot`, evitando saturar o pool `spawn_blocking` ou causar contenção de lock de escrita entre tasks Tokio).
  - **Pool Leitor Leve (2–4 conexões `SQLITE_OPEN_READ_ONLY`)** para consultas instantâneas da UI, MCP Server (`kage-mod-mcp`) e `kage-core search`.
- **Busca Lexical `< 1 ms` (`FTS5`):**
  - Tabela virtual `sessions_fts` usando `tokenize = 'unicode61 remove_diacritics 2'` (normaliza acentuação em PT-BR: buscar `"revisao"` encontra `"Revisão"`).
  - Índices sincronizados por triggers SQL (`AFTER INSERT`/`UPDATE`/`DELETE`) sobre `sessions` e atualização transacional do bloco `transcript_text` ao finalizar/editar segmentos.
  - Consulta com `bm25(sessions_fts, 0.0, 10.0, 6.0, 4.0, 2.0, 1.5, 1.0)` (peso `0.0` para `session_id UNINDEXED`, maior peso para `title` e `notes_md`, seguido de `summary_md`, `transcript_text`, `attendees_text` e `tags_text`) + `snippet()` com destaque de contexto. Em corpus pessoal típico (1.000–10.000 reuniões), buscas FTS5 em páginas em cache executam entre `0.15 ms` e `0.90 ms`.
  - Tabela complementar `segments_fts` para retornar diretamente o `start_ms` exato do segmento citado!
- **Busca Semântica Local (`sqlite-vec`):**
  - `transcript_chunks` armazena janelas deslizantes de ~250–350 tokens da transcrição (com `start_ms` e `end_ms` preservados) e `transcript_chunks_vec` (`USING vec0(...)`) armazena o vetor L2-normalizado (ex.: `float[384]` para `bge-small` / `all-MiniLM-L6-v2` ou `float[768]` conforme `embedding_model`).
  - Busca híbrida opcional combina `FTS5` (lexical) e `vec0` (cosseno/L2) via **Reciprocal Rank Fusion (RRF)**: $\text{score}(d) = \sum_{r \in \{\text{fts}, \text{vec}\}} \frac{1}{60 + \text{rank}_r(d)}$.
  - Caso o modelo local de embeddings ainda não tenha sido baixado ou esteja desativado, o sistema degrada graciosamente para `FTS5` puro sem erro.
- **Fila Durável Anti-Perda (`durable_jobs`):**
  - Armazena tarefas assíncronas críticas (`transcribe_segment`, `diarize_session`, `embed_session`, `summarize_session`, `convert_artifact`) com estados `pending`, `running`, `succeeded`, `failed_retryable`, `dead_letter`.
  - Protegida por `lease` (`locked_by`, `locked_until`), `attempts`, `max_attempts`, backoff exponencial com jitter e política de recuperação no startup.

#### 3.1.4 Protocolo de Escrita Atômica Anti-Corrupção e Recuperação no Startup

1. **Arquivos de Metadados e Texto (`metadata.json`, `transcript.txt`, `transcript.json`, `summary.md`, `exports/*`):**
   - Sempre seguir a sequência `atomic_write(target_path, bytes)`:
     1. Criar arquivo temporário no **mesmo diretório** (mesmo filesystem para garantir `rename` atômico POSIX/NTFS): `.<filename>.tmp.<pid>.<uuid_short>`.
     2. Escrever todo o buffer e chamar `sync_all()` (no macOS, executar `fcntl(fd, F_FULLFSYNC)` quando disponível, com fallback para `sync_all()`, pois `fsync` padrão no macOS apenas drena para o cache do controlador de disco).
     3. Fechar o descritor e executar `std::fs::rename(tmp_path, target_path)`.
     4. Sincronizar o diretório pai (`File::open(parent)?.sync_all()`) em sistemas POSIX (macOS/Linux) para persistir a entrada de diretório.
   - Para `notes.md`, antes de gravar edições vindas da UI, o backend verifica `expected_etag`/`sha256` opcional para evitar perda silenciosa se o usuário editou o arquivo simultaneamente no Obsidian.
2. **Persistência Incremental de Áudio (Anti-Crash):**
   - Durante a gravação, `kage-core-audio` grava quadros continuamente em `audio.opus.part` (flush de páginas Ogg a cada 1s) ou `audio.wav.part` (atualizando periódica ou atomicamente os frames PCM brutos).
   - Se o processo sofrer `SIGKILL` ou queda de energia, o arquivo `.part` mantém 100% do áudio capturado até o último segundo gravado.
3. **Rotina `recover_on_startup()`:**
   - Remove arquivos órfãos `*.tmp.*` deixados por escritas interrompidas antes do `rename`.
   - Localiza sessões com `status = 'recording'` ou presença de `*.part`:
     - Se `audio.wav.part`: recalcula `RIFF` size (`len - 8`) e `data` chunk size (`len - 44`), valida alinhamento de frame PCM e renomeia para `audio.wav` com `recovered_from_crash = true` no `metadata.json`.
     - Se `audio.opus.part`: verifica a última página Ogg com CRC32 válido, trunca apenas bytes finais parciais da última página incompleta e finaliza como `audio.opus`.
   - Reconcilia pastas em `recordings/` cujo `metadata.json` não esteja indexado no `index.sqlite` (ou cujo timestamp em disco seja mais novo que `sessions.updated_at`), garantindo que a pasta em disco e o índice permaneçam convergentes.
   - Rebaixa jobs em `durable_jobs` com `status = 'running'` e `locked_until < now` de volta para `pending`.

#### 3.1.5 Contrato de Eventos do `kage-core-bus`

O [`EventBus`](../../crates/core/kage-core-bus/src/lib.rs#L94-L111) atual usa `tokio::sync::broadcast::Sender<CoreEvent>`. Como `tokio::broadcast` é um canal em memória com capacidade finita (`RecvError::Lagged` descarta mensagens se um consumidor estiver lento ou offline quando o evento ocorrer), a arquitetura adota um **modelo híbrido Bus + Outbox/Job Durável**:

- **Eventos em Tempo Real (Baixa Latência / UI / Streaming):** trafegam via `CoreEvent` no `EventBus` (`SessionStarted`, `AudioSilenceWarning`, `TranscriptSegmentReady`, `SessionCompleted`, `ProviderFailover`).
- **Disparos Confiáveis Pós-Sessão (`kage-mod-summarizer`, `kage-mod-converter`, `kage-mod-scheduler`):**
  1. Ao concluir a sessão, `kage-core-storage` persiste `metadata.json`, `transcript.txt`, `transcript.json`, atualiza `sessions` + `sessions_fts` **e** insere o evento/job na tabela `durable_jobs` na mesma transação SQLite.
  2. Em seguida, publica [`CoreEvent::SessionCompleted`](../../crates/core/kage-core-bus/src/lib.rs#L76-L83) no `EventBus` para despertar imediatamente os módulos ativos em memória.
  3. Se o módulo estava reiniciando, atrasou ou o app foi fechado antes do término do resumo/exportação, o worker consome `durable_jobs` pendentes na próxima inicialização sem perda.

**Extensões Aditivas Propostas ao `kage-core-bus` (sem quebrar variantes existentes):**
- `CoreEvent::NotesUpdated { session_id: SessionId, notes_path: PathBuf, content_sha256: String, updated_at: DateTime<Utc> }`
- `CoreEvent::StorageIndexed { session_id: SessionId, session_dir: PathBuf, segment_count: usize }`
- `CoreEvent::ModuleArtifactReady { session_id: SessionId, module: String, artifact_kind: String, path: PathBuf, content_sha256: String }` (evento genérico com strings/metadados para que `kage-core-bus` continue 100% agnóstico a tipos de módulos externos).

```mermaid
sequenceDiagram
    participant Audio as "kage-core-audio"
    participant Storage as "kage-core-storage"
    participant Bus as "kage-core-bus"
    participant Sum as "kage-mod-summarizer"
    participant Conv as "kage-mod-converter"
    participant Sched as "kage-mod-scheduler"

    Audio->>Storage: "Stream frames PCM/Opus + TranscriptSegment"
    Storage->>Storage: "Write .part + fsync + atomic rename + SQLite WAL/FTS5 + durable_jobs"
    Storage->>Bus: "publish(SessionCompleted { session_id, session_dir, ... })"
    Bus-->>Sum: "notify SessionCompleted"
    Sum->>Storage: "Read notes.md + transcript + metadata.json"
    Sum->>Sum: "Fusão Granola + MiniJinja + Router LLM"
    Sum->>Storage: "atomic_write(summary.md) + update FTS5"
    Sum->>Bus: "publish(ModuleArtifactReady { summary.md })"
    Bus-->>Conv: "notify ModuleArtifactReady"
    Conv->>Storage: "Read summary.md -> AST -> Typst PDF / DOCX"
    Conv->>Storage: "atomic_write(exports/*.pdf, *.docx)"
    Conv->>Bus: "publish(ModuleArtifactReady { exports })"
    Bus-->>Sched: "optional post-meeting trigger (ou cron/OS timer)"
    Sched->>Storage: "Check SHA-256 export_artifact_hashes"
    Sched->>Sched: "Upload incremental para destinos + gravar export_runs"
```

---

### 3.2 `kage-mod-summarizer`: Fusão Estilo Granola/Humla, Templates MiniJinja & `kage-core-router`

#### 3.2.1 Algoritmo de Fusão (Notas Manuais + Transcrição + Metadados do Calendário)

Inspirado no fluxo *Granola / Humla*, o `kage-mod-summarizer` trata as fontes com papéis semânticos distintos e hierarquia explícita:

1. **Âncora de Prioridade (`manual_notes_md` — `notes.md`):**
   - Representa o que o usuário considerou importante durante a reunião (tópicos curtos, bullets, nomes parciais, lembretes como `"decidir prazo API com Ana"`).
   - No prompt do sistema, o LLM é instruído a **expandir e estruturar cada ponto das notas manuais** usando evidências concretas da transcrição, preservando a ênfase e o vocabulário do usuário.
   - Se `manual_notes_md` estiver ausente ou vazio (`None` / whitespace), o summarizer opera em modo **Transcrição Pura**, inferindo a estrutura exclusivamente pelos tópicos da transcrição e template.
2. **Fonte Factual (`transcript_text` / `transcript.json`):**
   - Fonte autoritativa para fatos, números, datas, compromissos e citações.
   - Regra estrita anti-alucinação: o prompt exige que **decisões, responsáveis e prazos** só sejam listados se tiverem respaldo explícito na transcrição ou nas notas manuais; quando ausentes, o campo deve usar marcador explícito (`"A definir"` / `"Não especificado na reunião"`).
   - Preserva marcadores de timestamp `[MM:SS]` ou `[HH:MM:SS]` quando presentes na transcrição formatada, permitindo que o `summary.md` inclua referências temporais rastreáveis.
3. **Contexto Estrutural (`SessionMetadata`):**
   - Injeta `title`, `started_at`/`date`, `attendees`, `tags` e `language_hint` para desambiguar pronomes/vozes genéricas e corrigir grafia de nomes próprios eventualmente distorcidos pelo STT.

**Tratamento de Reuniões Longas (Map-Reduce Hierárquico):**
- Quando `estimated_tokens(manual_notes + transcript) > model_context_budget`:
  1. Divide a transcrição em janelas cronológicas com sobreposição de ~150 tokens mantendo fronteiras de fala completas.
  2. Executa fase **Map** extraindo fatos, decisões, action items e citações com timestamps por bloco.
  3. Executa fase **Reduce** fundindo os extratos parciais com a íntegra de `manual_notes_md` (nunca resumida antes da hora para não perder a âncora do usuário) e `SessionMetadata`.

#### 3.2.2 Motor de Templates (`minijinja`) + Frontmatter YAML

- **Localização:** `_system/templates/summaries/*.md`.
- **Seeding Seguro (Fábrica + Customização Livre):** No primeiro startup (ou comando `kage templates sync`), o sistema grava os templates padrão de fábrica apenas se o arquivo não existir no disco. Edições feitas pelo usuário nos arquivos `.md` são preservadas intactas; o app pode ainda manter referência read-only `*.builtin.md` ou opção explícita de "Restaurar padrão".
- **Estrutura de Cada Arquivo de Template:**
  - **Bloco Frontmatter YAML** delimitado por `---`:
    - `id`: identificador estável (`executive-minutes`, `one-on-one`, `technical-adr`, `daily-standup`, `discovery`).
    - `name`: rótulo exibido na UI/CLI.
    - `description`: resumo curto da finalidade.
    - `pdf_theme`: nome do tema Typst padrão associado no `kage-mod-converter` (ex.: `executive-clean`).
    - `language`: idioma padrão de saída (ex.: `pt-BR`, sobrescrito por `SummaryRequest.output_language` quando informado).
    - `temperature`: `0.1`–`0.3` para alta fidelidade factual.
    - `output_fields`: definição declarativa dos campos JSON esperados do LLM (ex.: `overview`, `decisions`, `action_items`, `topics`, `blockers`, `risks`, `next_steps`).
    - `system_prompt`: instruções de persona, regras de fusão e anti-alucinação.
    - `user_prompt` (opcional): template MiniJinja customizável enviado ao LLM com `{{ notes }}`, `{{ transcript }}`, `{{ meeting }}`, `{{ output_language }}`; se omitido, usa o `user_prompt` padrão do `kage-mod-summarizer`.
  - **Corpo MiniJinja:** template Markdown final que recebe `meeting` (`title`, `date`, `attendees`, `tags`, `duration_human`), `notes`, `summary` (campos estruturados extraídos pelo LLM) e `provenance` (`template_id`, `provider_used`, `generated_at`).

**Catálogo Padrão de Fábrica:**

| `id` | Nome | Uso Principal | Tema PDF Sugerido |
| :--- | :--- | :--- | :--- |
| `executive-minutes` | Ata Executiva | Reuniões de alinhamento, liderança e decisão (`overview`, `decisions`, `action_items`) | `executive-clean` |
| `one-on-one` | Reunião 1:1 | Tópicos, feedback, bloqueios, desenvolvimento e próximos passos | `executive-clean` |
| `technical-adr` | Técnico / Arquitetura & ADR | Contexto, opções discutidas, trade-offs, decisão, riscos e dívidas técnicas | `technical-spec` |
| `daily-standup` | Daily / Standup | Agrupamento por participante: feito, planejado e bloqueios | `minimal` |
| `discovery` | Discovery / Requisitos | Dores identificadas, requisitos funcionais/não-funcionais, restrições e perguntas em aberto | `formal-minutes` |

**Pipeline de Renderização em 2 Estágios:**
1. O LLM é instruído a retornar um objeto **JSON estrito** compatível com `output_fields` (usando Structured Outputs / `response_format` quando suportado pelo provedor ou extração validada de bloco JSON com 1 retry corretivo leve).
2. O `minijinja::Environment` renderiza o corpo Markdown do template com auto-sanitização de quebras de linha em células de tabela Markdown (`|` escapado como `\|`, `\n` substituído por espaço em células GFM) e prefixa o frontmatter YAML de proveniência no arquivo `summary.md`.
3. Se o LLM local menor falhar em produzir JSON válido após o retry, aplica-se fallback seguro encapsulando a resposta textual em `summary.overview` para nunca descartar o trabalho já processado.

#### 3.2.3 Integração com `kage-core-router` e `PrivacyProfile`

- `kage-mod-summarizer` implementa `SummarizerEngine` utilizando um adaptador de roteamento que compartilha a mesma semântica de [`PrivacyProfile`](../../crates/core/kage-core-router/src/lib.rs#L11-L17), [`CircuitBreaker`](../../crates/core/kage-core-router/src/lib.rs#L47-L87) e [`ProviderFailure`](../../crates/core/kage-core-router/src/lib.rs#L27-L43) do `kage-core-router`:
  - **`PrivacyProfile::AirGappedLocalOnly`:** filtra estritamente a cadeia de provedores para instâncias locais (`ollama_local`, `llama_cpp_worker`). Qualquer provedor cloud configurado é ignorado em tempo de seleção (garantia estrutural de zero tráfego externo).
  - **`PrivacyProfile::HybridWithLocalFallback`:** percorre `router.llm.default_chain` (ex.: `["anthropic", "openai", "gemini", "ollama_local"]`), respeitando o estado `Closed`/`HalfOpen` do `CircuitBreaker` e acionando failover imediato quando `ProviderFailure::should_failover()` retorna `true` (`401/403`, `402`, `429`, `5xx`, timeout/rede).
- **Gestão de Chaves BYOK:** chaves da Anthropic/OpenAI/Gemini/OpenRouter ficam exclusivamente no cofre do sistema operacional via crate `keyring` (Keychain no macOS, Credential Manager no Windows, Secret Service no Linux).
- **Regra de Ouro:** qualquer erro em `kage-mod-summarizer` registra falha no `durable_jobs` (para reprocessamento posterior quando a rede/provedor voltar) e **jamais** afeta gravação ou transcrição em curso no Core.

---

### 3.3 `kage-mod-converter`: Pipeline AST Unificado em Rust Puro

#### 3.3.1 Arquitetura `AST-First` e Funcionamento Dual

O `kage-mod-converter` opera como biblioteca em Rust puro (**zero** Pandoc, LaTeX, LibreOffice ou Chromium), aceitando tanto o disparo automático pós-reunião quanto qualquer arquivo `.md` arbitrário selecionado pelo usuário na UI ou via `kage convert`.

```text
Markdown (+ YAML frontmatter) ──▶ comrak (GFM AST) ──▶ DocumentIr (AST Normalizado)
                                                             ├──▶ TypstBackend (typst + typst-pdf) ──▶ .pdf
                                                             ├──▶ DocxBackend (docx-rs) ─────────────▶ .docx
                                                             ├──▶ HtmlBackend (CSS Self-contained) ──▶ .html
                                                             └──▶ PlainBackend ──────────────────────▶ .txt
TranscriptJson / Timestamped MD ──▶ SegmentNormalizer ───────┴──▶ SubtitleBackend ───────────────────▶ .srt / .vtt
```

- **Parser Markdown:** `comrak` com extensões GFM habilitadas (`table`, `strikethrough`, `tasklist`, `autolink`, `footnotes`, `front_matter_delimiter`, `alerts`).
- **`DocumentIr` (Representação Intermediária Tipada):**
  - `frontmatter: Option<DocumentFrontmatter>` (`title`, `date`, `author`, `attendees`, `tags`, `pdf_theme`, `subtitle`).
  - `blocks: Vec<IrBlock>`: `Heading { level, inlines }`, `Paragraph(Vec<IrInline>)`, `List { ordered, start, items }`, `TaskList(Vec<TaskItem>)`, `Table { headers, alignments, rows }`, `CodeBlock { lang, code }`, `BlockQuote(Vec<IrBlock>)`, `Callout { kind, title, blocks }` (`Note`, `Tip`, `Important`, `Warning`, `Caution`), `ThematicBreak`, `Image { path_or_url, alt }`.
  - `inlines: Vec<IrInline>`: `Text`, `Strong`, `Emphasis`, `Strikethrough`, `Code`, `Link { url, label }`, `SoftBreak`, `HardBreak`, `TimestampRef { label, ms }`.
  - `timed_segments: Vec<TimedCaptionSegment>` (preenchido diretamente a partir de `transcript.json` ou extraído de linhas `[HH:MM:SS] Speaker: texto` quando `ConvertRequest` recebe apenas `markdown_input` para `Srt`/`Vtt`).

#### 3.3.2 Backend PDF via Typst Embutido (`typst` + `typst-pdf`)

- **World em Memória (`KageTypstWorld`):** implementa `typst::World` totalmente autocontido em memória:
  - **Zero acesso à rede** (não baixa pacotes `@preview/...` em runtime para preservar privacidade e funcionamento offline/air-gapped).
  - **Sandbox estrito de filesystem:** permite leitura apenas dentro de `<templates_dir>/pdf/` e de diretórios de sessão explicitamente autorizados no request, bloqueando `..` e symlinks fora da raiz para impedir vazamento de arquivos locais via Markdown malicioso.
  - **Fontes Embarcadas no Binário:** `Inter` (Regular, Medium, Bold, Italic) e `JetBrains Mono` (Regular, Bold) compiladas via `include_bytes!` (ou bundle embutido) e carregadas no `FontBook` do Typst — garantindo tipografia idêntica em macOS, Windows e Linux mesmo no modo portátil.
- **Compilação Segura (`DocumentIr` → Markup Typst → PDF):**
  - Todos os nós de texto passam por função dedicada `escape_typst_text()` escapando `#`, `$`, `@`, `<`, `>`, `*`, `_`, `\`, `[`, `]`, `` ` `` para evitar que conteúdo de uma reunião quebre a sintaxe Typst ou injete diretivas `#read(...)`.
  - O tema escolhido (ex.: `executive-clean.typ` em `_system/templates/pdf/`) define página, margens, cabeçalho corrente, rodapé `1 / 1`, paleta de cores e funções auxiliares (`#kage_callout`, estilos de tabela), e o conversor anexa o corpo gerado após o marcador `// @kage-body` (ou ao final do arquivo, preservando total compatibilidade com [`templates/pdf/executive-clean.typ`](../../templates/pdf/executive-clean.typ)).
  - Executa `typst::compile(&world)` → `typst_pdf::pdf(&document, &PdfOptions::default())` → grava atomicamente no `output_path` em **~20–80 ms**.

#### 3.3.3 Backend Word (`docx-rs`), HTML, TXT, SRT e VTT

- **DOCX (`TargetFormat::Docx` via `docx-rs`):**
  - Constrói pacote OOXML nativo em memória: define estilos `Heading1`..`Heading4`, `Normal`, `Code` (monoespaçado `JetBrains Mono` / `Consolas` com shading cinza claro), `Quote`, listas com numeração/marcadores e `[x]`/`[ ]` para tarefas, tabelas com bordas sutis (`#D1D5DB`), cabeçalho com fundo `#F3F4F6` e texto em negrito, hiperlinks clicáveis e rodapé com título/data extraídos do frontmatter.
- **HTML Self-Contained (`TargetFormat::HtmlStandalone`):**
  - Documento HTML5 único sem recursos externos: CSS embutido com tipografia moderna, suporte automático a modo claro/escuro e regras `@media print` (`break-inside: avoid` em tabelas e callouts).
  - Sanitização obrigatória de HTML/URLs: escapa `<script>`/HTML inline não confiável por padrão e permite apenas esquemas seguros em links (`https://`, `http://`, `mailto:`, `#`).
- **PlainText (`TargetFormat::PlainText`):**
  - Remove marcações Markdown mantendo estrutura legível por humanos (títulos destacados, listas indentadas, tabelas formatadas em colunas alinhadas).
- **Legendas (`TargetFormat::Srt` e `TargetFormat::Vtt`):**
  - Fonte primária recomendada: segmentos cronológicos de `transcript.json` (com `start_ms`, `end_ms`, `speaker_id`/nome mapeado).
  - Fallback para `ConvertRequest` puro com `markdown_input`: parser dedicado extrai linhas `[HH:MM:SS]` / `[MM:SS]`, inferindo `end_ms` pelo início do próximo segmento (ou heurística de ~4s quando último).
  - Formatação:
    - **SRT:** índice sequencial `1..N`, `HH:MM:SS,mmm --> HH:MM:SS,mmm`, prefixo `[Speaker] texto`, quebra automática em até 2 linhas de 42 caracteres.
    - **VTT:** cabeçalho `WEBVTT`, `HH:MM:SS.mmm --> HH:MM:SS.mmm`, tag semântica `<v Speaker>texto</v>`.

#### 3.3.4 Modos de Operação (Pós-Reunião vs. Standalone)

1. **Pós-Reunião Automático:** configurável por perfil/regra (ex.: ao emitir `ModuleArtifactReady` do `summary.md`, gera automaticamente `exports/resumo.pdf` e/ou `exports/resumo.docx` via `durable_jobs`).
2. **Ferramenta Standalone:** na UI (aba *Conversor de Documentos* com drag-and-drop em lote) e na CLI `kage convert <input.md> --to pdf,docx,html --theme executive-clean --out <dir>`, converte qualquer `.md` fora da pasta `recordings/` sem tocar no banco de reuniões.

---

### 3.4 `kage-mod-scheduler`: Motor Cron Tokio, Catch-Up, Exportação Incremental e OS Timers

#### 3.4.1 Motor Cron em Tokio e Exclusão Mútua GUI vs. CLI

- **Parser Cron:** crate `croner` (suporta sintaxe padrão de 5 campos `min hour dom mon dow`, aliases `@daily`/`@weekly`, e cálculo determinístico de próxima execução em fuso IANA via `chrono-tz`).
- **Execução Dual sem Corrida:**
  - Quando a interface Tauri está aberta, um loop Tokio interno verifica `export_jobs` a cada 30–60s e também escuta eventos de *system wake* (ex.: `NSWorkspace.didWakeNotification` no macOS ou detecção de salto entre relógio monotônico `Instant` e relógio de parede `Utc::now()`).
  - Quando a interface está fechada, o timer nativo do SO invoca `kage run-scheduled-exports`.
  - Para impedir que GUI e `kage` executem o mesmo job em paralelo, `run_due_jobs` adquire antes um lock advisory não-bloqueante em `_system/locks/scheduler.lock` (via `fs2::FileExt::try_lock_exclusive`) + transação SQLite verificando estado. Se a GUI já estiver executando o ciclo, a invocação headless encerra limpo com código `0` (skip por lock ativo).

#### 3.4.2 Política de *Catch-Up* Pós-Hibernação e Coalescência

Para cada job habilitado com `next_run_at <= now`:
1. Se `catch_up_on_wake == true`:
   - Executa **uma única rodada coalescida** (`trigger_kind = 'catch_up'`) processando todas as sessões elegíveis desde a última exportação bem-sucedida até `now` — evitando tempestade de $N$ execuções redundantes caso o notebook tenha ficado desligado por dias.
   - Após o ciclo, recalcula `next_run_at = cron.find_next_occurrence(now)`.
2. Se `catch_up_on_wake == false`:
   - Registra um `export_runs` com `status = 'skipped_missed_window'` (auditoria) e avança `next_run_at = cron.find_next_occurrence(now)`.
3. **Gatilho Pós-Reunião (`trigger_mode = 'after_session'`):** permite opcionalmente agendar exportação $N$ minutos após `SessionCompleted` / `SummaryGenerated` (ex.: `delay_secs = 300`), garantindo que resumo e PDF já tenham sido produzidos antes do envio.

#### 3.4.3 Exportação Incremental por Hash SHA-256 e Nomenclatura Parametrizada

- Antes de enviar qualquer artefato para o destino:
  1. Filtra sessões candidatas (`calendar_filter`, `tag_filter`, janela temporal ou apenas novas/modificadas).
  2. Para cada item em `ScheduledExportJob.artifacts`:
     - `AudioOriginal`: usa `audio.opus` / `audio.wav` / `audio.flac` (ou transcodificação opcional para `.mp3` quando explicitamente configurada no job).
     - `TranscriptTxt`: usa `transcript.txt` (com opção de regeneração sem timestamps/speakers conforme configuração do job).
     - `SummaryMarkdown`: usa `summary.md`.
     - `SummaryPdf` / `SummaryDocx`: se não existir em `exports/` ou se `sha256(summary.md)` tiver mudado desde a última geração, invoca `kage-mod-converter` automaticamente antes de exportar!
     - `BundleZip`: empacota em arquivo `.zip` determinístico (via crate `zip`) os artefatos da sessão.
  3. Calcula `content_sha256` do arquivo final e consulta `export_artifact_hashes` pela chave composta `(job_id, session_id, artifact_kind, destination_fingerprint)`.
  4. Se o hash for idêntico ao já exportado para aquele destino, contabiliza como `skipped_count += 1` (zero tráfego/cópia redundante). Se novo ou modificado, exporta e faz `UPSERT` na tabela `export_artifact_hashes`.
- **Nomenclatura Parametrizada Segura:**
  - Suporta tokens `{YYYY}`, `{MM}`, `{DD}`, `{HH}`, `{mm}`, `{slug}`, `{session_id}`, `{tipo}`, `{ext}` (padrão: `{YYYY}-{MM}-{DD}_{slug}_{tipo}.{ext}`).
  - Cada token substituído e o caminho relativo final passam por sanitização estrita removendo `..`, barras invertidas e caracteres de controle, garantindo que nenhum destino grave fora da pasta/prefixo configurado.

#### 3.4.4 Destinos de Exportação e Gestão de Credenciais

> [!NOTE]
> **Alinhamento com Stub [`crates/modules/kage-mod-scheduler/src/lib.rs`](../../crates/modules/kage-mod-scheduler/src/lib.rs#L30-L35):**
> O stub atual declara `LocalFolder`, `S3Compatible`, `WebDav` e `Webhook`. Conforme o requisito do item 4 da especificação, esta RFC formaliza a adição da variante **`Sftp`** (e campos de referência a credenciais no cofre do SO), além do campo `naming_pattern` e `enabled` na estrutura do job.

| Destino | Implementação Rust Recomendada | Autenticação / Segurança | Semântica de Escrita |
| :--- | :--- | :--- | :--- |
| **`LocalFolder`** | `tokio::fs` + escrita atômica `.tmp` + `rename` | Permissões locais do usuário (cobre iCloud Drive, Google Drive, OneDrive, Dropbox, NAS montado, Syncthing) | Cria subpastas se configuradas (`YYYY/MM`); atomic rename evita sync parcial de clientes cloud. |
| **`S3Compatible`** | `reqwest` com assinatura AWS SigV4 (ou `object_store` feature `aws`) — menor impacto de binário que `aws-sdk-s3` completo | `access_key_id` e `secret_access_key` armazenados no Keychain/Credential Manager via `keyring` (`credential_ref`) | `PUT` com `Content-SHA256` e `x-amz-content-sha256`; retry exponencial em `429`/`5xx`. |
| **`Sftp`** *(extensão aditiva)* | `russh` + `russh-sftp` (Pure Rust async SSH/SFTP, sem dependência de `libssh2` em C) | Chave privada local + passphrase ou senha via `keyring`; verificação de `known_hosts` / fingerprint obrigatória (nunca aceitar host key cegamente em produção) | Upload para `<nome>.tmp` seguido de `rename` SFTP no servidor remoto. |
| **`WebDav`** | `reqwest` (`MKCOL` recursivo + `PUT`) | Bearer token / Basic Auth via `keyring` | Garante diretórios via `MKCOL` idempotente e envia arquivo via stream `PUT`. |
| **`Webhook`** | `reqwest` (`POST` JSON metadata ou `multipart/form-data` com anexos) | Token + segredo HMAC-SHA256 via `keyring`; cabeçalho `X-KageKoe-Signature` | Idempotency key `X-KageKoe-Delivery-Id` (`run_id + session_id + hash`); retry com backoff até 3x. |

#### 3.4.5 Integração Nativa com Timers do SO (Zero-Admin User Space)

Os instaladores registram o comando headless **`kage run-scheduled-exports`** (CLI composta do Anel Externo) sem privilégios de administrador:

1. **macOS (`~/Library/LaunchAgents/dev.miyake.kagekoe.exporter.plist`):**
   - Alinhado ao identificador de bundle `dev.miyake.kagekoe` em [`tauri.conf.json`](../../apps/desktop/src-tauri/tauri.conf.json#L5).
   - Usa `StartInterval = 900` (15 minutos). O `launchd` executa automaticamente ao acordar do sleep caso o intervalo tenha vencido, permitindo que `kage` aplique a lógica de `catch_up_on_wake` do SQLite:
   ```xml
   <?xml version="1.0" encoding="UTF-8"?>
   <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
   <plist version="1.0">
   <dict>
       <key>Label</key>
       <string>dev.miyake.kagekoe.exporter</string>
       <key>ProgramArguments</key>
       <array>
           <string>/usr/local/bin/kage</string>
           <string>run-scheduled-exports</string>
       </array>
       <key>StartInterval</key>
       <integer>900</integer>
       <key>RunAtLoad</key>
       <true/>
       <key>ProcessType</key>
       <string>Background</string>
       <key>StandardOutPath</key>
       <string>/tmp/kage-koe-exporter.out.log</string>
       <key>StandardErrorPath</key>
       <string>/tmp/kage-koe-exporter.err.log</string>
   </dict>
   </plist>
   ```
   *(No modo portátil, `ProgramArguments` aponta para o caminho absoluto atual do executável `kage` com `--data-dir <root_dir>`).*

2. **Windows (Agendador de Tarefas em escopo de usuário — sem `/RL HIGHEST`):**
   ```powershell
   schtasks /Create /F /SC MINUTE /MO 15 `
     /TN "KageKoe\ScheduledExports" `
     /TR "`"$env:LOCALAPPDATA\KageKoe\kage.exe`" run-scheduled-exports"
   ```

3. **Linux (`~/.config/systemd/user/kage-export.service` + `kage-export.timer`):**
   ```ini
   # ~/.config/systemd/user/kage-export.service
   [Unit]
   Description=KageKoe Scheduled Export Runner

   [Service]
   Type=oneshot
   ExecStart=%h/.local/bin/kage run-scheduled-exports

   # ~/.config/systemd/user/kage-export.timer
   [Unit]
   Description=Trigger KageKoe Scheduled Exports every 15 minutes

   [Timer]
   OnBootSec=2min
   OnUnitActiveSec=15min
   Persistent=true

   [Install]
   WantedBy=timers.target
   ```

---

### 3.5 Schemas SQL Completos, Exemplos de Templates e Contratos Rust

#### 3.5.1 Schema SQLite Completo (`V001__core_storage_and_modules.sql`)

```sql
-- Executado por conexão na abertura (fora de transação para journal_mode):
-- PRAGMA journal_mode = WAL;
-- PRAGMA synchronous = NORMAL;
-- PRAGMA foreign_keys = ON;
-- PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS schema_migrations (
    version     INTEGER PRIMARY KEY,
    name        TEXT NOT NULL,
    applied_at  TEXT NOT NULL
);

-- Catálogo de sessões gravadas (espelho indexado de recordings/YYYY/MM/<slug>/metadata.json)
CREATE TABLE IF NOT EXISTS sessions (
    id                  TEXT PRIMARY KEY,              -- UUID v4
    slug                TEXT NOT NULL,
    dir_path            TEXT NOT NULL UNIQUE,          -- Caminho relativo a WorkspacePaths.root_dir (portável!)
    title               TEXT NOT NULL DEFAULT '',
    started_at          TEXT NOT NULL,                 -- RFC 3339 UTC
    ended_at            TEXT,
    duration_ms         INTEGER NOT NULL DEFAULT 0,
    capture_mode        TEXT NOT NULL CHECK (capture_mode IN ('MeetingDualTrack', 'MicOnly')),
    audio_format        TEXT NOT NULL DEFAULT 'opus',
    audio_rel_path      TEXT,
    audio_sha256        TEXT,
    calendar_event_id   TEXT,
    attendees_json      TEXT NOT NULL DEFAULT '[]',    -- JSON array de strings
    attendees_text      TEXT NOT NULL DEFAULT '',      -- Desnormalizado para FTS5
    tags_json           TEXT NOT NULL DEFAULT '[]',
    tags_text           TEXT NOT NULL DEFAULT '',
    language_hint       TEXT,
    privacy_profile     TEXT NOT NULL DEFAULT 'HybridWithLocalFallback',
    status              TEXT NOT NULL CHECK (status IN ('recording', 'completed', 'recovered', 'failed')),
    notes_md            TEXT NOT NULL DEFAULT '',
    notes_sha256        TEXT,
    summary_md          TEXT NOT NULL DEFAULT '',
    summary_sha256      TEXT,
    transcript_text     TEXT NOT NULL DEFAULT '',
    metadata_updated_at TEXT NOT NULL,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_started_at ON sessions(started_at DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_status ON sessions(status);
CREATE INDEX IF NOT EXISTS idx_sessions_calendar_event ON sessions(calendar_event_id);

-- Segmentos normalizados da transcrição (sincronizados com transcript.json)
CREATE TABLE IF NOT EXISTS transcript_segments (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    start_ms        INTEGER NOT NULL,
    end_ms          INTEGER NOT NULL,
    channel         TEXT NOT NULL CHECK (channel IN ('LocalMic', 'SystemAudio', 'Mixed')),
    speaker_id      TEXT,
    speaker_label   TEXT NOT NULL DEFAULT '',
    text            TEXT NOT NULL,
    is_final        INTEGER NOT NULL DEFAULT 1,
    provider        TEXT NOT NULL,
    confidence      REAL,
    UNIQUE(session_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_segments_session_time
    ON transcript_segments(session_id, start_ms);

-- Índice FTS5 principal para busca < 1ms em reuniões
CREATE VIRTUAL TABLE IF NOT EXISTS sessions_fts USING fts5(
    session_id UNINDEXED,
    title,
    notes_md,
    summary_md,
    transcript_text,
    attendees_text,
    tags_text,
    content='sessions',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_insert AFTER INSERT ON sessions BEGIN
    INSERT INTO sessions_fts(rowid, session_id, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES (new.rowid, new.id, new.title, new.notes_md, new.summary_md, new.transcript_text, new.attendees_text, new.tags_text);
END;

CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_delete AFTER DELETE ON sessions BEGIN
    INSERT INTO sessions_fts(sessions_fts, rowid, session_id, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES ('delete', old.rowid, old.id, old.title, old.notes_md, old.summary_md, old.transcript_text, old.attendees_text, old.tags_text);
END;

CREATE TRIGGER IF NOT EXISTS trg_sessions_fts_update AFTER UPDATE ON sessions BEGIN
    INSERT INTO sessions_fts(sessions_fts, rowid, session_id, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES ('delete', old.rowid, old.id, old.title, old.notes_md, old.summary_md, old.transcript_text, old.attendees_text, old.tags_text);
    INSERT INTO sessions_fts(rowid, session_id, title, notes_md, summary_md, transcript_text, attendees_text, tags_text)
    VALUES (new.rowid, new.id, new.title, new.notes_md, new.summary_md, new.transcript_text, new.attendees_text, new.tags_text);
END;

-- Índice FTS5 granular por segmento (permite pular para o segundo exato start_ms)
CREATE VIRTUAL TABLE IF NOT EXISTS segments_fts USING fts5(
    session_id UNINDEXED,
    start_ms UNINDEXED,
    speaker_label,
    text,
    content='transcript_segments',
    content_rowid='id',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS trg_segments_fts_insert AFTER INSERT ON transcript_segments BEGIN
    INSERT INTO segments_fts(rowid, session_id, start_ms, speaker_label, text)
    VALUES (new.id, new.session_id, new.start_ms, new.speaker_label, new.text);
END;

CREATE TRIGGER IF NOT EXISTS trg_segments_fts_delete AFTER DELETE ON transcript_segments BEGIN
    INSERT INTO segments_fts(segments_fts, rowid, session_id, start_ms, speaker_label, text)
    VALUES ('delete', old.id, old.session_id, old.start_ms, old.speaker_label, old.text);
END;

CREATE TRIGGER IF NOT EXISTS trg_segments_fts_update AFTER UPDATE ON transcript_segments BEGIN
    INSERT INTO segments_fts(segments_fts, rowid, session_id, start_ms, speaker_label, text)
    VALUES ('delete', old.id, old.session_id, old.start_ms, old.speaker_label, old.text);
    INSERT INTO segments_fts(rowid, session_id, start_ms, speaker_label, text)
    VALUES (new.id, new.session_id, new.start_ms, new.speaker_label, new.text);
END;

-- Chunks semânticos e tabela vetorial sqlite-vec (extensão vec0)
CREATE TABLE IF NOT EXISTS transcript_chunks (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    chunk_index     INTEGER NOT NULL,
    start_ms        INTEGER NOT NULL,
    end_ms          INTEGER NOT NULL,
    content         TEXT NOT NULL,
    embedding_model TEXT NOT NULL,
    content_sha256  TEXT NOT NULL,
    UNIQUE(session_id, chunk_index)
);

-- Dimensão fixa conforme modelo padrão embarcado/local (ex.: 384 para all-MiniLM / bge-small)
CREATE VIRTUAL TABLE IF NOT EXISTS transcript_chunks_vec USING vec0(
    chunk_id INTEGER PRIMARY KEY,
    embedding float[384] distance_metric=cosine
);

-- Histórico de resumos gerados por kage-mod-summarizer
CREATE TABLE IF NOT EXISTS summaries (
    id              TEXT PRIMARY KEY,              -- UUID v4
    session_id      TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    template_id     TEXT NOT NULL,
    output_language TEXT NOT NULL,
    provider_used   TEXT NOT NULL,
    privacy_profile TEXT NOT NULL,
    source_hash     TEXT NOT NULL,                 -- SHA-256(notes + transcript + template)
    file_rel_path   TEXT NOT NULL,
    is_active       INTEGER NOT NULL DEFAULT 1,
    created_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_summaries_session ON summaries(session_id, created_at DESC);

-- Fila durável anti-perda (Core STT offline, embeddings, summarizer, converter)
CREATE TABLE IF NOT EXISTS durable_jobs (
    id              TEXT PRIMARY KEY,              -- UUID v4
    job_kind        TEXT NOT NULL,                 -- 'stt_reprocess' | 'embed_session' | 'summarize' | 'convert'
    session_id      TEXT REFERENCES sessions(id) ON DELETE CASCADE,
    dedupe_key      TEXT UNIQUE,
    payload_json    TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('pending', 'running', 'succeeded', 'failed_retryable', 'dead_letter')),
    priority        INTEGER NOT NULL DEFAULT 100,
    attempts        INTEGER NOT NULL DEFAULT 0,
    max_attempts    INTEGER NOT NULL DEFAULT 5,
    next_attempt_at TEXT NOT NULL,
    locked_by       TEXT,
    locked_until    TEXT,
    last_error      TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_durable_jobs_poll
    ON durable_jobs(status, next_attempt_at, priority);

-- Jobs agendados do kage-mod-scheduler
CREATE TABLE IF NOT EXISTS export_jobs (
    id                      TEXT PRIMARY KEY,      -- UUID v4
    name                    TEXT NOT NULL UNIQUE,
    enabled                 INTEGER NOT NULL DEFAULT 1,
    cron_expr               TEXT NOT NULL,
    timezone                TEXT NOT NULL DEFAULT 'Local',
    trigger_mode            TEXT NOT NULL DEFAULT 'cron' CHECK (trigger_mode IN ('cron', 'after_session', 'both')),
    post_session_delay_secs INTEGER NOT NULL DEFAULT 300,
    artifacts_json          TEXT NOT NULL,         -- JSON array de ExportArtifact
    destination_kind        TEXT NOT NULL CHECK (destination_kind IN ('LocalFolder', 'S3Compatible', 'Sftp', 'WebDav', 'Webhook')),
    destination_config_json TEXT NOT NULL,         -- Sem segredos; credenciais referenciam keyring
    destination_fingerprint TEXT NOT NULL,         -- Hash estável do destino p/ controle incremental
    naming_pattern          TEXT NOT NULL DEFAULT '{YYYY}-{MM}-{DD}_{slug}_{tipo}.{ext}',
    calendar_filter         TEXT,
    tag_filter              TEXT,
    catch_up_on_wake        INTEGER NOT NULL DEFAULT 1,
    last_run_at             TEXT,
    next_run_at             TEXT NOT NULL,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_export_jobs_due
    ON export_jobs(enabled, next_run_at);

-- Histórico de execuções do agendador
CREATE TABLE IF NOT EXISTS export_runs (
    id              TEXT PRIMARY KEY,              -- UUID v4
    job_id          TEXT NOT NULL REFERENCES export_jobs(id) ON DELETE CASCADE,
    trigger_kind    TEXT NOT NULL CHECK (trigger_kind IN ('scheduled', 'catch_up', 'manual', 'post_session')),
    status          TEXT NOT NULL CHECK (status IN ('running', 'succeeded', 'partial_failure', 'failed', 'skipped_missed_window')),
    started_at      TEXT NOT NULL,
    finished_at     TEXT,
    exported_count  INTEGER NOT NULL DEFAULT 0,
    skipped_count   INTEGER NOT NULL DEFAULT 0,
    failed_count    INTEGER NOT NULL DEFAULT 0,
    error_summary   TEXT
);

CREATE INDEX IF NOT EXISTS idx_export_runs_job_time
    ON export_runs(job_id, started_at DESC);

-- Controle incremental de exportação por SHA-256
CREATE TABLE IF NOT EXISTS export_artifact_hashes (
    job_id                  TEXT NOT NULL REFERENCES export_jobs(id) ON DELETE CASCADE,
    session_id              TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    artifact_kind           TEXT NOT NULL,
    destination_fingerprint TEXT NOT NULL,
    content_sha256          TEXT NOT NULL,
    remote_location         TEXT NOT NULL,
    bytes_written           INTEGER NOT NULL,
    exported_at             TEXT NOT NULL,
    PRIMARY KEY (job_id, session_id, artifact_kind, destination_fingerprint)
);
```

Exemplo de consulta híbrida `< 1 ms` no `FTS5`:
```sql
SELECT
    s.id,
    s.title,
    s.started_at,
    s.dir_path,
    bm25(sessions_fts, 0.0, 10.0, 6.0, 4.0, 2.0, 1.5, 1.0) AS rank_score,
    snippet(sessions_fts, 4, '[', ']', '...', 18) AS transcript_snippet
FROM sessions_fts
JOIN sessions s ON s.rowid = sessions_fts.rowid
WHERE sessions_fts MATCH ?1
ORDER BY rank_score
LIMIT ?2;
```

#### 3.5.2 Exemplos Completos de Templates (MiniJinja + YAML e Typst)

##### A. Template MiniJinja com Frontmatter YAML (`_system/templates/summaries/technical-adr.md`)

Compatível com o mesmo formato adotado em [`templates/summaries/executive-minutes.md`](../../templates/summaries/executive-minutes.md) e [`templates/summaries/one-on-one.md`](../../templates/summaries/one-on-one.md):

```markdown
---
id: technical-adr
name: Técnico & Decisão Arquitetural
description: Sintetiza discussões técnicas, alternativas avaliadas, decisões e riscos com fusão prioritária das notas manuais.
pdf_theme: technical-spec
language: pt-BR
temperature: 0.15
output_fields:
  overview: string
  context_and_constraints: list[string]
  alternatives_considered: list[{ name: string, pros: string, cons: string }]
  decisions: list[{ summary: string, timestamp: string|null }]
  action_items: list[{ owner: string, task: string, due: string|null }]
  risks: list[{ risk: string, mitigation: string }]
system_prompt: |
  Você é um arquiteto de software principal.
  Regra de fusão Granola/Humla:
  1. Use `manual_notes_md` como âncora prioritária de estrutura, termos e focos do autor.
  2. Use `transcript` como única fonte factual para decisões, nomes, números, prazos e citações.
  3. Nunca invente decisões ou responsáveis ausentes nas fontes; se omitido, preencha "A definir".
  4. Responda estritamente em JSON válido conforme `output_fields`.
user_prompt: |
  Idioma de saída: {{ output_language }}
  Reunião: {{ meeting.title }} ({{ meeting.date }})
  Participantes: {{ meeting.attendees | join(", ") }}

  === NOTAS MANUAIS (ÂNCORA PRIORITÁRIA) ===
  {% if manual_notes_md %}{{ manual_notes_md }}{% else %}Nenhuma anotação manual fornecida.{% endif %}

  === TRANSCRIÇÃO FACTUAL ===
  {{ transcript_text }}
---
# {{ meeting.title }}

- **Data:** {{ meeting.date }}
- **Participantes:** {{ meeting.attendees | join(", ") }}
{% if meeting.tags | length > 0 %}- **Tags:** {{ meeting.tags | join(", ") }}{% endif %}

## Contexto e Resumo Técnico
{{ summary.overview }}

{% if summary.context_and_constraints | length > 0 %}
## Restrições e Drivers
{% for item in summary.context_and_constraints %}
- {{ item }}
{% endfor %}
{% endif %}

{% if summary.alternatives_considered | length > 0 %}
## Alternativas Avaliadas
| Opção | Pontos Positivos | Pontos Negativos |
| :--- | :--- | :--- |
{% for alt in summary.alternatives_considered %}
| {{ alt.name }} | {{ alt.pros }} | {{ alt.cons }} |
{% endfor %}
{% endif %}

## Decisões Registradas
{% for decision in summary.decisions %}
- {{ decision.summary }}{% if decision.timestamp %} `{{ decision.timestamp }}`{% endif %}
{% endfor %}

## Action Items
| Responsável | Ação | Prazo |
| :--- | :--- | :--- |
{% for item in summary.action_items %}
| {{ item.owner }} | {{ item.task }} | {{ item.due | default("A definir") }} |
{% endfor %}

{% if summary.risks | length > 0 %}
> [!WARNING]
> **Riscos Levantados**
{% for r in summary.risks %}
> - **{{ r.risk }}:** {{ r.mitigation }}
{% endfor %}
{% endif %}
```

##### B. Template Typst Completo (`_system/templates/pdf/executive-clean.typ`)

Estende diretamente o esqueleto existente em [`templates/pdf/executive-clean.typ`](../../templates/pdf/executive-clean.typ) com cabeçalho/rodapé com paginação, estilos de tabela multi-página, blocos de código e helper de callouts:

```typst
// Template Typst base para conversão embutida Markdown -> PDF em Rust puro (`kage-mod-converter`)
#let doc-title = sys.inputs.at("title", default: "Registro de Reunião")
#let doc-date = sys.inputs.at("date", default: "")

#set page(
  paper: "a4",
  margin: (top: 2.4cm, bottom: 2.2cm, left: 2cm, right: 2cm),
  header: context {
    if counter(page).get().first() > 1 [
      #set text(size: 8.5pt, fill: rgb("#6b7280"))
      #grid(
        columns: (1fr, auto),
        [#doc-title],
        [#doc-date],
      )
      #v(0.2em)
      #line(length: 100%, stroke: 0.4pt + rgb("#e5e7eb"))
    ]
  },
  footer: context [
    #line(length: 100%, stroke: 0.4pt + rgb("#e5e7eb"))
    #v(0.3em)
    #set text(size: 8.5pt, fill: rgb("#6b7280"))
    #grid(
      columns: (1fr, auto),
      [Gerado localmente por KageKoe],
      [Página #counter(page).display("1 de 1", both: true)],
    )
  ],
)

#set text(font: "Inter", size: 10.5pt, fill: rgb("#1f2937"), lang: "pt")
#set par(leading: 0.68em, justify: false)
#set heading(numbering: none)

#show heading.where(level: 1): it => [
  #set text(size: 18pt, weight: "bold", fill: rgb("#111827"))
  #block(below: 0.6em, it)
  #line(length: 100%, stroke: 0.8pt + rgb("#d1d5db"))
  #v(0.4em)
]

#show heading.where(level: 2): it => [
  #v(0.6em)
  #set text(size: 13pt, weight: "semibold", fill: rgb("#111827"))
  #block(below: 0.4em, sticky: true, it)
]

#show raw.where(block: true): it => block(
  width: 100%,
  fill: rgb("#f9fafb"),
  stroke: 0.5pt + rgb("#e5e7eb"),
  inset: 9pt,
  radius: 4pt,
  text(font: "JetBrains Mono", size: 9pt, it),
)

#show raw.where(block: false): it => box(
  fill: rgb("#f3f4f6"),
  inset: (x: 3pt, y: 0pt),
  outset: (y: 2pt),
  radius: 2pt,
  text(font: "JetBrains Mono", size: 9.2pt, it),
)

#set table(
  stroke: 0.5pt + rgb("#d1d5db"),
  inset: 7pt,
  fill: (_, y) => if y == 0 { rgb("#f3f4f6") } else if calc.odd(y) { white } else { rgb("#f9fafb") },
)

#let kage_callout(kind: "note", title: "Nota", body) = {
  let palette = if kind == "warning" or kind == "caution" {
    (bg: rgb("#fef3c7"), border: rgb("#d97706"), fg: rgb("#92400e"))
  } else if kind == "important" {
    (bg: rgb("#ede9fe"), border: rgb("#7c3aed"), fg: rgb("#5b21b6"))
  } else {
    (bg: rgb("#eff6ff"), border: rgb("#2563eb"), fg: rgb("#1e40af"))
  }
  block(
    width: 100%,
    fill: palette.bg,
    stroke: (left: 3pt + palette.border),
    inset: 10pt,
    radius: (right: 4pt),
    [
      #text(weight: "bold", fill: palette.fg, title)
      #v(0.25em)
      #body
    ],
  )
}

// @kage-body — O corpo convertido do DocumentIr é injetado abaixo pelo `kage-mod-converter`
```

#### 3.5.3 Contratos e Traits Rust (Alinhados aos Stubs Existentes)

Os contratos abaixo preservam integralmente todos os nomes e assinaturas já definidos nos stubs do repositório e documentam as extensões recomendadas:

```rust
// ============================================================================
// 1. kage-core-storage (Anel Interno — zero dependências de kage-mod-*)
// ============================================================================
use std::path::{Path, PathBuf};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kage_core_bus::{CaptureMode, SessionId, SessionMetadata, TranscriptSegment};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

// Preserva StorageError existente + variantes de banco/recuperação
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("erro de I/O no armazenamento local: {0}")]
    Io(#[from] std::io::Error),
    #[error("erro de serialização JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("erro no índice SQLite: {0}")]
    Database(String),
    #[error("sessão não encontrada: {0}")]
    SessionNotFound(SessionId),
    #[error("conflito de versão otimista no arquivo: {0}")]
    Conflict(String),
}

// RuntimeMode e WorkspacePaths preservam assinatura exata de crates/core/kage-core-storage/src/lib.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeMode {
    Portable,
    Installed,
}

#[derive(Debug, Clone)]
pub struct WorkspacePaths {
    pub mode: RuntimeMode,
    pub root_dir: PathBuf,
    pub system_dir: PathBuf,
    pub recordings_dir: PathBuf,
    pub stories_dir: PathBuf,
    pub templates_dir: PathBuf,
    pub models_dir: PathBuf,
    pub sqlite_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub session_id: SessionId,
    pub title: String,
    pub started_at: DateTime<Utc>,
    pub dir_path: PathBuf,
    pub score: f64,
    pub snippet: String,
    pub matched_start_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub temp_files_cleaned: usize,
    pub audio_headers_repaired: usize,
    pub orphaned_sessions_reindexed: usize,
    pub stale_jobs_requeued: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub id: Uuid,
    pub job_kind: String,
    pub session_id: Option<SessionId>,
    pub dedupe_key: Option<String>,
    pub payload_json: serde_json::Value,
    pub attempts: u32,
    pub max_attempts: u32,
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn recover_on_startup(&self) -> Result<RecoveryReport, StorageError>;
    async fn create_session(
        &self,
        session_id: SessionId,
        mode: CaptureMode,
        started_at: DateTime<Utc>,
        metadata: &SessionMetadata,
    ) -> Result<PathBuf, StorageError>;
    async fn append_segments(&self, segments: &[TranscriptSegment]) -> Result<(), StorageError>;
    async fn finalize_session(&self, session_id: SessionId, ended_at: DateTime<Utc>) -> Result<(), StorageError>;
    async fn save_manual_notes(
        &self,
        session_id: SessionId,
        markdown: &str,
        expected_sha256: Option<&str>,
    ) -> Result<String, StorageError>;
    async fn search_fts(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, StorageError>;
    async fn search_hybrid(&self, query: &str, query_embedding: Option<&[f32]>, limit: usize) -> Result<Vec<SearchHit>, StorageError>;
}

#[async_trait]
pub trait DurableJobQueue: Send + Sync {
    async fn enqueue(&self, job: JobRecord) -> Result<(), StorageError>;
    async fn lease_next(&self, worker_id: &str, job_kinds: &[&str], lease_secs: u64) -> Result<Option<JobRecord>, StorageError>;
    async fn ack_success(&self, job_id: Uuid) -> Result<(), StorageError>;
    async fn nack_retry(&self, job_id: Uuid, error: &str, backoff_secs: u64) -> Result<(), StorageError>;
}

// Escrita atômica reutilizável pelo Core e por módulos consumidores
pub fn atomic_write_bytes(target_path: &Path, data: &[u8]) -> Result<String, StorageError>;
```

```rust
// ============================================================================
// 2. kage-mod-summarizer (Anel Externo)
// ============================================================================
use async_trait::async_trait;
use kage_core_bus::SessionMetadata;
use kage_core_router::{PrivacyProfile, ProviderFailure};
use serde::{Deserialize, Serialize};

// Preserva exatamente SummaryRequest, SummaryOutput e SummarizerEngine do stub
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryRequest {
    pub template_id: String,
    pub metadata: SessionMetadata,
    pub manual_notes_md: Option<String>,
    pub transcript_text: String,
    pub output_language: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SummaryOutput {
    pub markdown: String,
    pub provider_used: String,
}

#[async_trait]
pub trait SummarizerEngine: Send + Sync {
    async fn summarize(&self, request: &SummaryRequest) -> Result<SummaryOutput, ProviderFailure>;
}

// Estruturas internas/complementares do módulo de templates e roteamento
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateFrontmatter {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub pdf_theme: Option<String>,
    pub language: Option<String>,
    pub temperature: Option<f32>,
    pub system_prompt: String,
    pub user_prompt: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SummaryPipelineConfig {
    pub privacy_profile: PrivacyProfile,
    pub max_context_tokens: usize,
    pub redact_secrets_before_cloud: bool,
}
```

```rust
// ============================================================================
// 3. kage-mod-converter (Anel Externo — Pure Rust AST -> Typst/DOCX/HTML/SRT)
// ============================================================================
use std::path::PathBuf;
use serde::{Deserialize, Serialize};
use thiserror::Error;

// Preserva exatamente ConvertError, TargetFormat, ConvertRequest e DocumentConverter do stub
#[derive(Debug, Error)]
pub enum ConvertError {
    #[error("erro de parser Markdown: {0}")]
    Parse(String),
    #[error("erro de renderização no formato destino: {0}")]
    Render(String),
    #[error("erro de I/O: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetFormat {
    PdfTypst,
    Docx,
    HtmlStandalone,
    PlainText,
    Srt,
    Vtt,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertRequest {
    pub markdown_input: String,
    pub target: TargetFormat,
    pub template_name: Option<String>,
    pub output_path: PathBuf,
}

pub trait DocumentConverter: Send + Sync {
    fn convert(&self, request: &ConvertRequest) -> Result<PathBuf, ConvertError>;
}

// IR normalizado compartilhado por todos os backends do conversor
#[derive(Debug, Clone, Default)]
pub struct DocumentFrontmatter {
    pub title: Option<String>,
    pub date: Option<String>,
    pub author: Option<String>,
    pub attendees: Vec<String>,
    pub tags: Vec<String>,
    pub pdf_theme: Option<String>,
    pub subtitle: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TimedCaptionSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct DocumentIr {
    pub frontmatter: Option<DocumentFrontmatter>,
    pub blocks: Vec<IrBlock>,
    pub timed_segments: Vec<TimedCaptionSegment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlignment {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
pub struct TaskItem {
    pub checked: bool,
    pub blocks: Vec<IrBlock>,
}

#[derive(Debug, Clone)]
pub enum IrBlock {
    Heading { level: u8, inlines: Vec<IrInline> },
    Paragraph(Vec<IrInline>),
    List { ordered: bool, start: u64, items: Vec<Vec<IrBlock>> },
    TaskList(Vec<TaskItem>),
    Table { headers: Vec<Vec<IrInline>>, alignments: Vec<TableAlignment>, rows: Vec<Vec<Vec<IrInline>>> },
    CodeBlock { language: Option<String>, code: String },
    Callout { kind: String, title: String, blocks: Vec<IrBlock> },
    BlockQuote(Vec<IrBlock>),
    Image { path_or_url: String, alt: String },
    ThematicBreak,
}

#[derive(Debug, Clone)]
pub enum IrInline {
    Text(String),
    Strong(Vec<IrInline>),
    Emphasis(Vec<IrInline>),
    Strikethrough(Vec<IrInline>),
    Code(String),
    Link { label: Vec<IrInline>, url: String },
    TimestampRef { label: String, ms: u64 },
    SoftBreak,
    HardBreak,
}
```

```rust
// ============================================================================
// 4. kage-mod-scheduler (Anel Externo — Cron, Catch-Up e Destinos)
// ============================================================================
use std::path::PathBuf;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("expressão cron inválida: {0}")]
    InvalidCron(String),
    #[error("falha ao exportar para destino: {0}")]
    Destination(String),
    #[error("erro de persistência/conversão no agendador: {0}")]
    Internal(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportArtifact {
    AudioOriginal,
    TranscriptTxt,
    SummaryMarkdown,
    SummaryPdf,
    SummaryDocx,
    BundleZip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ExportDestination {
    LocalFolder { path: PathBuf },
    S3Compatible { bucket: String, prefix: String, endpoint: Option<String>, credential_ref: String },
    Sftp { host: String, port: u16, username: String, remote_dir: PathBuf, credential_ref: String },
    WebDav { endpoint: String, credential_ref: String },
    Webhook { url: String, credential_ref: Option<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledExportJob {
    pub id: Uuid,
    pub name: String,
    pub enabled: bool,
    pub cron_expr: String,
    pub timezone: String,
    pub artifacts: Vec<ExportArtifact>,
    pub destination: ExportDestination,
    pub naming_pattern: String,
    pub calendar_filter: Option<String>,
    pub catch_up_on_wake: bool,
    pub last_run_at: Option<DateTime<Utc>>,
}

#[async_trait]
pub trait ExportScheduler: Send + Sync {
    async fn run_due_jobs(&self, now: DateTime<Utc>) -> Result<usize, SchedulerError>;
}

#[async_trait]
pub trait DestinationUploader: Send + Sync {
    fn fingerprint(&self) -> String;
    async fn upload_file(
        &self,
        local_path: &std::path::Path,
        remote_filename: &str,
        content_sha256: &str,
    ) -> Result<String, SchedulerError>;
}
```

#### 3.5.4 Dependências Cargo por Anel (Preservando Isolamento do Core)

| Crate | Dependências Permitidas | Dependências Proibidas |
| :--- | :--- | :--- |
| **`kage-core-storage`** | `rusqlite` (`bundled`), `sqlite-vec`, `sha2`, `fs2`, `chrono`, `uuid`, `serde`, `serde_json`, `thiserror`, `tokio`, `kage-core-bus` | Qualquer `kage-mod-*`, `minijinja`, `typst`, `docx-rs`, `comrak`, `reqwest` |
| **`kage-core-cli`** | `clap`, `tokio`, `kage-core-audio`, `kage-core-bus`, `kage-core-storage`, `kage-core-stt`, `kage-core-vad`, `kage-core-router`, `kage-core-diarization` | Qualquer `kage-mod-*` |
| **`kage-mod-summarizer`** | `minijinja`, `serde_yml`, `sha2`, `async-trait`, `kage-core-bus`, `kage-core-router`, `kage-core-storage` | `typst`, `docx-rs`, `tauri` |
| **`kage-mod-converter`** | `comrak`, `typst`, `typst-pdf`, `docx-rs`, `serde`, `serde_yml`, `thiserror` | `tauri`, `rusqlite`, clientes de rede |
| **`kage-mod-scheduler`** | `croner`, `chrono-tz`, `sha2`, `zip`, `fs2`, `reqwest` (rustls), `russh`, `russh-sftp`, `keyring`, `kage-core-storage`, `kage-mod-converter` | `tauri`, UI |
| **`kage` (Anel Externo CLI)** | `clap`, `tokio`, `kage-core-*`, `kage-mod-summarizer`, `kage-mod-converter`, `kage-mod-scheduler` | `tauri` (headless puro) |

---

## 4. Estratégia de Testes, Riscos, Limitações e Gatilhos de Revisão

### 4.1 Checklist de Testes Obrigatórios

- **Fronteira Hexagonal & Compilação Isolada:**
  - `cargo test -p 'kage-core-*'` deve compilar e passar sem nenhuma crate `kage-mod-*` no grafo (`cargo tree -p kage-core-storage` e `cargo tree -p kage-core-cli` auditados em CI).
- **Storage & Anti-Corrupção (`kage-core-storage`):**
  - Teste de `atomic_write_bytes` simulando arquivo `.tmp` órfão e validando preservação integral do arquivo anterior.
  - Teste de `recover_on_startup()` com `.wav.part` sem header `RIFF` atualizado e `.opus.part` truncado no meio de uma página Ogg.
  - Benchmark de latência `FTS5` com 5.000 sessões sintéticas (~10 MB de transcrições) validando consulta `MATCH` + `snippet()` `< 1 ms` em cache quente.
  - Teste de normalização diacrítica PT-BR (`"revisao"` encontra `"Revisão"`).
  - Teste de ciclo completo `DurableJobQueue` (`enqueue` -> `lease_next` expirado -> re-lease após timeout -> `ack_success` / `dead_letter`).
- **Summarizer (`kage-mod-summarizer`):**
  - Teste unitário de fusão com mock LLM verificando que `notes.md` é mantido intacto e que o `summary.md` renderizado pelo `minijinja` escapa `|` em células de tabela.
  - Teste de bloqueio estrito de provedores cloud quando `PrivacyProfile::AirGappedLocalOnly` está ativo.
  - Teste de failover (`429` / `503` -> próximo provedor -> abertura de `CircuitBreaker`).
- **Converter (`kage-mod-converter`):**
  - Golden tests gerando `.pdf` (verificando header `%PDF-1.7`, número de páginas e texto extraído), `.docx` (validando abertura e XML `word/document.xml` dentro do ZIP), `.html` (verificando remoção/escape de `<script>` e links `javascript:`), `.srt` e `.vtt`.
  - Teste de sandbox do `KageTypstWorld` garantindo que `#read("/etc/passwd")` vindo de Markdown malicioso seja escapado no AST e bloqueado pelo sandbox.
  - Teste de desempenho garantindo conversão de ata típica (5 páginas) em `< 100 ms`.
- **Scheduler (`kage-mod-scheduler`):**
  - Teste de *catch-up* com relógio injetado (`now`): simular notebook suspenso por 3 dias (`catch_up_on_wake = true` -> executa exatamente 1 ciclo coalescido; `false` -> marca `skipped_missed_window` e avança `next_run_at`).
  - Teste de exportação incremental por SHA-256: segunda execução sem alterações pula 100% dos artefatos (`skipped_count == N`); editar `summary.md` reexporta apenas `SummaryMarkdown` e regenera/reexporta `SummaryPdf`.
  - Teste de lock exclusivo simultâneo garantindo que dois runners (`GUI` + `kage run-scheduled-exports`) nunca duplicam uploads.

### 4.2 Riscos Técnicos e Mitigações

| Risco | Impacto | Mitigação |
| :--- | :--- | :--- |
| **`tokio::broadcast` descartar `SessionCompleted` sob carga** | Alto (resumo/exportação não dispara) | Padrão **Outbox + `durable_jobs`** em SQLite: evento em memória só acelera o wakeup; o trabalho garantido vem do banco. |
| **Tamanho do binário com `typst` + fontes + `sqlite-vec` + `russh`** | Médio (+15–25 MB) | Embutir apenas os pesos essenciais de fonte (`Inter` Regular/Bold/Italic + `JetBrains Mono` Regular/Bold); usar `reqwest` + `rustls` em vez de `aws-sdk-s3` completo. |
| **Keychain/Secret Service bloquear execução headless de `LaunchAgent` ou Linux sem sessão gráfica** | Médio/Alto (falha silenciosa de exportação S3/SFTP) | Configurar ACL do item no Keychain para o binário assinado (`KageKoe Local Dev`, [ADR-0003](../adrs/0003-self-signed-local-codesign-tcc.md)); registrar erro acionável em `export_runs` e notificar na próxima abertura da UI. |
| **Links ou sintaxe Typst malformada vinda de Markdown arbitrário** | Médio (falha ao gerar PDF) | Escape rigoroso de caracteres especiais Typst no compilador IR e fallback diagnóstico em `ConvertError::Render`. |
| **Contenção de escrita SQLite entre GUI e `kage` CLI** | Médio (`SQLITE_BUSY`) | `WAL` + `busy_timeout = 5000` + lock exclusivo de scheduler + ator escritor único por processo. |
| **Incompatibilidade de versão/ABI de `sqlite-vec` em cross-compile** | Médio | Fixar versão exata do `sqlite-vec` no workspace, validar `cargo check` nos 3 alvos (macOS arm64/x86_64, Win x64, Linux x64) e degradar graciosamente para `FTS5` puro se módulo vetorial estiver desativado via feature flag. |

### 4.3 Limitações Conhecidas e Gatilhos de Revisão

- **Limitações Atuais:**
  - Criptografia em repouso por arquivo (`age` / SQLCipher) não faz parte do escopo desta RFC e será endereçada em conjunto com a **RFC 06 (Build, Segurança Local & TCC)**.
  - Sincronização multi-dispositivo bidirecional (CRDT / Litestream / PocketBase) fica fora de escopo no MVP; `LocalFolder` apontando para iCloud/Syncthing ou `S3Compatible` cobre backups unidirecionais.
  - Tabelas Markdown extremamente largas (10+ colunas) em PDF A4 retrato podem exigir ajuste futuro de orientação paisagem automática no `KageTypstWorld`.
- **Gatilhos de Revisão desta RFC:**
  1. Se o acervo pessoal ultrapassar **50.000 chunks vetoriais** com latência de busca vetorial `> 50 ms`, avaliar índice ANN/HNSW ou quantização binária no `sqlite-vec`.
  2. Ao introduzir a CLI composta `kage` no workspace, executar imediatamente a limpeza de [`crates/core/kage-core-cli/src/main.rs`](../../crates/core/kage-core-cli/src/main.rs#L1-L25).
  3. Antes de marcar esta RFC como `Accepted`, criar o diagrama editável `docs/architecture/04-storage-pipeline.excalidraw` e derivar o ADR correspondente de persistência/conversão/agendamento.

### 4.4 Revisão e Próximos Passos

- **Feedback de Revisão:** *(Aberto — registrar comentários de arquitetura e decisões de trade-off antes de alterar `Status` para `Accepted`.)*
- **Ações Derivadas após Aprovação:**
  1. Criar ADR específico consolidando a escolha Filesystem-First + Typst Embutido + Scheduler Híbrido (sem tratar esta RFC como registro final de ADR).
  2. Adicionar `rusqlite`, `sqlite-vec`, `minijinja`, `comrak`, `typst`, `typst-pdf`, `docx-rs`, `croner` e `russh-sftp` às dependências controladas do workspace conforme a matriz da Seção 3.5.4.
  3. Reconciliar o texto placeholder de `crates/core/kage-core-cli/src/main.rs` e criar o binário `kage` no Anel Externo.
