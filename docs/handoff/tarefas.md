# Quadro de tarefas

> Cada tarefa é independente dentro da sua onda e tem uma **área de arquivos** própria, para que vários agentes trabalhem em paralelo sem conflito.
> O que é "pronto" e quando parar: [`definition-of-done.md`](definition-of-done.md) (DoD universal + critério de parada). Os critérios abaixo **somam-se** a ele.
> Status: ⬜ livre · 🔵 em andamento · ⏳ pronta, aguardando hardware · ✅ concluída (com commit) · ⛔ bloqueada.
> **Quem muda o status:** em modo paralelo, o orquestrador; em modo solo, o próprio agente.

## Regras de área (valem para todas as tarefas)

- **Área:** a tarefa só edita os arquivos listados em "Área". Se precisar de mais, é motivo de parada (DoD §3.4), exceto nas "Exceções" de cada tarefa.
- **Documentos compartilhados ficam com o orquestrador.** Em modo paralelo, nenhuma tarefa edita estes arquivos; o texto vai no relatório:
  - `MEMORY.md`, `tarefas.md` e `marcos-0-4.md`;
  - `como-testar.md`;
  - RFC 07 e `validation-and-improvements.md`.
- **Dependências novas:**
  - declare no `Cargo.toml` **da própria crate**, com versão explícita; não mexa no `[workspace.dependencies]` da raiz (o orquestrador move depois);
  - não edite o `Cargo.lock` à mão.
- **Testes não usam rede real nem permissões do macOS.** Para HTTP, use um servidor local no próprio teste. Para STT, use um provedor falso, como o `EchoStt` de `kage-core-cli/src/recording.rs`.

---

## Onda 1 (12 tarefas, em 3 lotes de 4 agentes em paralelo): ✅ concluída em 2026-12-11

Resta uma validação em hardware: a T10 (`SpeechAnalyzer`), no roteiro [`como-testar.md` §2j](como-testar.md). Todas as outras estão ✅.

Dentro de um lote, nenhuma tarefa edita o mesmo arquivo que outra. Os lotes rodam **em sequência**: cada um parte do resultado integrado do anterior. Prompts e protocolo em [`prompt-paralelo.md`](prompt-paralelo.md).

| Lote | Tarefas | Observação |
|---|---|---|
| **1** | T01, T06, T05, T12 | T12 (RFC 08) vem antes da T08, que lê o formato de workflows |
| **2** | T02, T03, T07, T11 | T02 parte da T01 (`main.rs`); T03 antes da T04 (conversor); T11 depois da T06 (storage) |
| **3** | T04, T08, T09, T10 | T04 parte da T03; T08 lê a RFC 08; T10 parte da T02 (`kage-core-stt`) |

### T01: `kage-core transcribe <arquivo>` · Marco 0, fatia 4
- **Status:** ✅ concluída · **Lote 1** · **Depende de:** nada. · **Commit:** `74402e0` (integrado em `6880c3a`). · **Validada em hardware 2026-12-11:** o `audio.flac` da sessão 18:19 foi retranscrito (sessão `18-24_ret2`, 18 segmentos, `completed`, encontrada por `search`) — teor coincide com o `transcript.txt` original. Roteiro: [`como-testar.md` §2g](como-testar.md)
- **Área:**
  - `crates/core/kage-core-cli/src/transcription.rs` (novo, lógica sem SO);
  - `crates/core/kage-core-cli/src/transcribe.rs` (novo, interface `macos-live`);
  - `crates/core/kage-core-cli/examples/batch_transcribe.rs`;
  - `crates/core/kage-core-cli/src/lib.rs`.
- **Exceções:** em `src/main.rs`, só a variante `Command::Transcribe` e o seu `match`. No `Cargo.toml` da CLI, só dependências novas.
- **Ler:**
  - `examples/batch_transcribe.rs` (base);
  - `src/recording.rs` e `src/record.rs` (padrões a reaproveitar);
  - `src/live.rs` (`make_vad`, `apple_sequential`);
  - RFC 04 §3.1.2 (contratos de arquivo);
  - handoff, seção "Como o `record` foi montado".
- **Critérios de aceite:**
  1. `kage-core transcribe <arquivo.wav|.flac> [--title] [--lang pt-BR] [--tag ...] [--channel mic|system] [--json]` cria uma sessão `completed`. A pasta tem `audio.flac` (FLAC verificado do arquivo de entrada), `transcript.txt`, `transcript.json` e `metadata.json`. O texto é encontrado por `kage-core search`.
  2. Áudio estéreo segue a mesma convenção do `record`: esquerda = `LocalMic` ("Você"), direita = `SystemAudio` ("Remoto"). Áudio mono vira um único canal, escolhido por `--channel` (padrão `system`).
  3. Qualquer taxa de amostragem funciona: o áudio é reamostrado para 16 kHz só para VAD e STT, e o áudio salvo mantém a taxa original.
  4. A lógica fica em `kage_core_cli::transcription`, independente de SO, e recebe o STT por injeção. Os testes usam o STT falso e cobrem:
     - estéreo, com segmentos dos dois canais em ordem de tempo;
     - mono;
     - entrada FLAC;
     - arquivo inválido ou vazio, que dá erro claro e **não deixa sessão em `recording`**.
  5. Com Apple Speech real, usa `SequentialRecognizer` em lote (`partials = false`) e um VAD por canal (`live::make_vad`: Silero se configurado, senão energia).
  6. Sem a feature `macos-live`, o comando explica como compilar, como o `record` já faz.
  7. O `examples/batch_transcribe.rs` passa a reutilizar `transcription`, sem lógica duplicada.
  8. O relatório traz um roteiro de hardware para o `como-testar.md` §2g: transcrever o `audio.flac` de uma sessão real e comparar com o `transcript.txt` dela.
- **Fora do escopo:** retranscrever uma sessão existente (`--session`), que precisa de uma API nova no storage; vai para a onda 2.

### T02: `ModelManager` + `kage-core models` · Marco 0, fatia 4 / Marco 1, fatia 3
- **Status:** ✅ concluída · **Lote 2** · **Depende de:** T01 integrada. · **Commit:** `7589539` (integrado em `b09413f` com fix de cfg). Whisper fora do catálogo (pendência: fixar SHA-256 oficial).
- **Área:**
  - `crates/core/kage-core-stt/src/models/` (novo);
  - `crates/core/kage-core-stt/Cargo.toml` e `src/lib.rs` (`pub mod`);
  - `crates/core/kage-core-cli/src/models.rs` (novo).
- **Exceções:** em `kage-core-cli/src/main.rs`, só a variante `Command::Models` e o seu `match`.
- **Ler:**
  - RFC 02 §4.6, §7.2 (`ModelManager`, `ModelManagerError`) e §8.3 (`models.manifest.json`);
  - RFC 07 §1, linha `kage-core-stt` (recebe `models_dir: PathBuf` e **não depende de `kage-core-storage`**);
  - `scripts/fetch-vad-assets.sh` (SHA-256 do Silero).
- **Critérios de aceite:**
  1. O `ModelManager` fica atrás da feature `model-download` (`reqwest` com `rustls-tls`, `sha2`).
  2. Download resumível:
     - baixa para `<models_dir>/.staging/<id>/<arquivo>.part`;
     - usa `Range: bytes=<offset>-` quando o servidor manda `Accept-Ranges: bytes`;
     - se o servidor não aceita `Range`, recomeça do zero.
  3. Verificação SHA-256 de todos os arquivos:
     - se algum hash diverge, apaga `.staging/<id>` e devolve `ChecksumMismatch`;
     - se todos batem, grava `.verified.json` e faz `rename` atômico para `<models_dir>/<id>`;
     - um modelo sem verificação nunca é reportado como instalado.
  4. Os testes usam um servidor HTTP local, sem internet, e cobrem:
     - retomada após interrupção;
     - servidor sem `Range`;
     - 1 byte adulterado, que gera `ChecksumMismatch` e limpa o staging;
     - `verify`, que detecta corrupção de um modelo instalado.
  5. Catálogo embutido:
     - `silero-vad-v5`, com o SHA do script;
     - entradas Whisper só com SHA-256 de fonte oficial verificável (cite a URL no relatório). Sem isso, ficam fora e o relatório diz por quê.
  6. A CLI ganha `kage-core models list | download <id> | verify [<id>] | remove <id>`, com `--json`:
     - usa `WorkspacePaths::models_dir`;
     - mostra o progresso numa linha só.
     - Sem a feature, `download` explica como compilar.
  7. `verify-boundaries` continua OK; `kage-core-stt` não depende de `kage-core-storage`.
- **Fora do escopo:**
  - runtimes como a `libonnxruntime.dylib` (continuam no script);
  - o evento `ModelAssetUpdated` no bus (onda 2).

### T03: Conversor, parte 1: IR + HTML/TXT + SRT/VTT · Marco 2, fatia 3
- **Status:** ✅ concluída · **Lote 2** · **Depende de:** nada. · **Commit:** `7698236` (integrado em `fbcf7a9`).
- **Área:** `crates/modules/kage-mod-converter/**`, exceto `src/pdf/**` (T04).
- **Exceções:** nenhuma.
- **Ler:** RFC 04 §3.3.1, §3.3.3, §3.3.4, §3.1.2 (formato do `transcript.json`) e §3.5.3; ADR-0007.
- **Critérios de aceite:**
  1. `comrak` (GFM: tabelas, listas de tarefas, tachado, notas de rodapé) gera um `DocumentIr` próprio. O frontmatter YAML é lido com `serde_yml`.
  2. HTML standalone e **sanitizado**:
     - HTML cru e `<script>` do Markdown saem escapados (teste);
     - o CSS vai embutido;
     - nada é buscado na rede.
  3. Saída TXT legível: títulos, listas e tabelas alinhadas.
  4. SRT e VTT a partir de `transcript.json`:
     - timestamps no formato correto;
     - prefixo de falante ("Você:", "Remoto:");
     - quebra de linha em ≤ 42 caracteres;
     - testes *golden* com fixture.
  5. `DocumentConverter` implementado para `HtmlStandalone`, `PlainText`, `Srt` e `Vtt`. `PdfTypst` e `Docx` devolvem um erro tipado "ainda não suportado".
  6. Nenhuma dependência do core: o `transcript.json` é lido com uma struct local que espelha o contrato.
- **Fora do escopo:** PDF (T04), DOCX e o emissor IR → Typst (onda 2).

### T04: Conversor, parte 2: motor PDF Typst isolado · Marco 2, fatia 3
- **Status:** ✅ concluída · **Lote 3** · **Depende de:** T03 integrada (compartilham `Cargo.toml` e `lib.rs` do conversor). · **Commit:** `ede15fa` (integrado em `7558884`; nota dos limites em `293a78a`). `typst =0.15.1`; fontes Inter 4.1 e JetBrains Mono 2.304 (OFL 1.1, baixadas pelo mantenedor, commit `21d2aa3`; origem e SHA-256 em `fonts/README.md`). Benchmark em `--release`: 1ª chamada 19 ms, mediana 1,2 ms (< 100 ms). Sandbox auditada por revisor independente: 37 documentos hostis, nenhum escapa para disco ou rede. **Limites conhecidos** (sem timeout/memória, WASM via `plugin`, teto de `FileId`, cache do `comemo`) documentados em `src/pdf/mod.rs` e na RFC 07 §6.1.1.
- **Área:** `crates/modules/kage-mod-converter/src/pdf/**`, `crates/modules/kage-mod-converter/fonts/**` (novo) e `crates/modules/kage-mod-converter/tests/pdf_*.rs`.
- **Exceções:** no `Cargo.toml` e no `src/lib.rs` da crate, só as dependências e o `pub mod pdf;`.
- **Ler:** RFC 04 §3.3.2 e §3.5.2-B (`executive-clean.typ`); RFC 07, risco #7 (injeção); `templates/pdf/executive-clean.typ`.
- **Critérios de aceite:**
  1. `KageTypstWorld` implementa `typst::World` com um sistema de arquivos **virtual**: só os arquivos passados explicitamente.
     - `#read("/etc/passwd")`, `#image("/…")` e caminhos com `..` falham com erro (teste);
     - `#import "@preview/…"` falha com erro claro, sem rede (teste).
  2. As fontes Inter e JetBrains Mono ficam embutidas (`include_bytes!`). A licença OFL fica junto, em `fonts/`, e a origem (URL e versão) vai no relatório.
  3. `render_pdf(source, inputs) -> Vec<u8>`:
     - a saída começa com `%PDF-`;
     - compila o `executive-clean.typ` com dados de exemplo;
     - é determinístico: mesma entrada gera os mesmos bytes, com a data vinda dos inputs (teste).
  4. Benchmark `#[ignore]` em `--release`: documento simples em < 100 ms. Registre o número no relatório.
  5. Versão do `typst` fixada numa versão publicada no crates.io há pelo menos 2 semanas.
- **Fora do escopo:** converter `DocumentIr` → Typst (onda 2, depende de T03) e DOCX.

### T05: Router: `ResilientRouter::execute` + AirGapped + `DurableJobQueue` · Marco 2, fatia 1
- **Status:** ✅ concluída · **Lote 1** · **Depende de:** nada. · **Commit:** `b09dccf` (integrado em `1187c12`)
- **Área:** `crates/core/kage-core-router/**`.
- **Exceções:** nenhuma.
- **Ler:**
  - RFC 02 §6.2–§6.6 e §7.1;
  - RFC 07 §1, linha `kage-core-router` (**proibido** `rusqlite`/`reqwest`);
  - o `CircuitBreaker` existente (`b4ce32f`);
  - `validation-and-improvements.md` §6.
- **Critérios de aceite:**
  1. A trait `RoutedProvider` (com `is_remote`) e o `ResilientRouter::execute(request, policy)`:
     - percorre os candidatos na ordem da política;
     - pula circuitos abertos;
     - faz retry com backoff exponencial e jitter, com relógio e RNG injetáveis nos testes;
     - respeita `Retry-After`;
     - faz failover quando `should_failover()`.
  2. `PrivacyProfile::AirGappedLocalOnly` é **estrutural**: os provedores remotos são filtrados antes da execução, e um teste conta 0 chamadas a eles.
  3. Quando tudo falha e o job é durável, ele vai para a trait `DurableJobQueue`, definida aqui conforme a RFC 02 §7.1, com uma implementação em memória para testes. O SQLite fica para a onda 2.
  4. A seleção de provedor para streaming (`select_streaming`) devolve o primeiro saudável e permitido. Failover no meio do stream fica fora.
  5. Testes:
     - 429 com `Retry-After`;
     - 5xx seguido de failover;
     - tudo fora, então enfileira;
     - AirGapped;
     - sonda única em `HalfOpen` preservada.
- **Fora do escopo:** clientes HTTP BYOK (Deepgram e outros), que entram na onda 2 em outra crate.

### T06: Storage v2: filas, `summaries`, `update_summary` + busca < 1 ms · Marco 0 (DoD) / Marco 2, fatia 1
- **Status:** ✅ concluída · **Lote 1** · **Depende de:** nada. · **Commit:** `41cc8c9` (integrado em `c7965b1`). · Benchmark `search`: mediana **37,4 µs** em --release (< 1 ms) Se precisar da trait `DurableJobQueue` (que a T05 cria), pare: ela só prepara as colunas de `router_jobs`.
- **Área:** `crates/core/kage-core-storage/**`, exceto `src/vault/**` (T11).
- **Exceções:** em `kage-core-bus`, só se a RFC exigir um campo novo em `RecoveryReport`/`SessionStore`. Nesse caso, avise no relatório.
- **Ler:**
  - RFC 07 §3.3 (DDL de `router_jobs`, `pipeline_jobs`, `summaries`) e a reconciliação "Filas Duráveis" (RFC 07 §0/§1);
  - RFC 04 §3.1.3–§3.1.5;
  - `migrations.rs`;
  - o `recover_on_startup` atual.
- **Critérios de aceite:**
  1. Migração `core_storage` v2 cria `router_jobs`, `pipeline_jobs` e `summaries` conforme a DDL. Testes:
     - atualizar um banco v1 com dados para v2 sem perda;
     - rodar a migração de novo não faz nada.
  2. `finalize_session` insere o job `summarize_session` em `pipeline_jobs` **na mesma transação** (outbox) antes de publicar `SessionCompleted` (teste).
  3. API de `PipelineJobQueue`: `enqueue`, `claim` com lease, `complete`, `fail_retryable` com backoff, e `dead_letter` após o máximo de tentativas.
  4. `recover_on_startup` devolve para a fila os jobs `running` com lease vencido e preenche `stale_jobs_requeued` (teste).
  5. `SessionStore::update_summary`:
     - grava `summary.md` de forma atômica;
     - grava a linha em `summaries`;
     - atualiza o FTS, e um teste mostra `search` achando um termo do resumo.
  6. **DoD do Marco 0:** benchmark `#[ignore]` com 1.000 sessões × 50 segmentos. A mediana do `search` em `--release` deve ser < 1 ms. Registre o número no relatório.
  7. O ator escritor continua único; `rusqlite` continua só aqui.
- **Fora do escopo:** `impl DurableJobQueue for SqliteRouterJobQueue` (onda 2, depende de T05). As colunas de `router_jobs` já ficam prontas.

### T07: Summarizer: fusão + MiniJinja + Map-Reduce · Marco 2, fatia 2
- **Status:** ✅ concluída · **Lote 2** · **Depende de:** nada. · **Commit:** `c3af296` (integrado em `e7087f1`).
- **Área:** `crates/modules/kage-mod-summarizer/**`.
- **Exceções:** pode ler `templates/summaries/*.md`, mas não editar.
- **Ler:** RFC 04 §3.2.1–§3.2.3 e §3.5.2-A; RFC 02 §7.4.
- **Critérios de aceite:**
  1. Fusão com prioridade `notes.md` > transcrição > metadados, conforme a §3.2.1. Testes de precedência.
  2. Os templates `minijinja` usam frontmatter YAML (`serde_yml`) e modo *strict undefined*. Os 2 templates de `templates/summaries/` renderizam com uma fixture (teste *golden*).
  3. A porta `LlmClient` é uma trait async; os testes usam um mock. Map-Reduce entra quando a transcrição passa do orçamento de tokens:
     - os pedaços têm sobreposição;
     - a divisão é determinística (teste).
  4. Proteção contra injeção de prompt: a transcrição vai delimitada como dado, nunca como instrução. Uma transcrição com "ignore as instruções anteriores" fica dentro do bloco de dados (teste).
  5. `SummaryOutput` traz o markdown final, com frontmatter `template_id`, `provider` e `generated_at` (relógio injetável).
  6. A crate não usa rede nem storage: é só a lógica.
- **Fora do escopo:** clientes LLM reais e persistência via `update_summary` (onda 2).

### T08: Scheduler: cron, catch-up, lock e exportação incremental · Marco 2, fatia 4
- **Status:** ✅ concluída · **Lote 3** · **Commit:** `ebae29c` (integrado em `d8aa0a7`). 49 testes no scheduler; sem divergência com a RFC 08. · **Depende de:** T12 integrada (leia `docs/rfcs/08-workflows.md`). A RFC pode remodelar a camada de workflows, mas estas primitivas valem nos dois casos; se houver contradição, registre como desvio em vez de forçar.
- **Área:** `crates/modules/kage-mod-scheduler/**`.
- **Exceções:** nenhuma.
- **Ler:** RFC 04 §3.4.1–§3.4.4; RFC 07 §6.1.2 (decisão de workflows).
- **Critérios de aceite:**
  1. Próximas execuções com `croner` + `chrono-tz` no fuso do usuário, com testes nas transições de horário de verão (ex.: `America/New_York`).
  2. Catch-up coalescido: depois de uma suspensão que perdeu N disparos, roda **uma** vez (teste com relógio simulado).
  3. Lock `fs2` num diretório de locks recebido por parâmetro: a segunda instância recebe `AlreadyRunning` (teste).
  4. Plano incremental por SHA-256 atrás da trait `ArtifactHashStore`, com implementação em memória:
     - a segunda execução pula 100% dos arquivos inalterados (teste);
     - alterar um arquivo reexporta só esse arquivo.
  5. Destino `LocalFolder`:
     - cópia atômica;
     - nome parametrizado (`{date}_{title}`, sanitizado para os três sistemas operacionais).
- **Fora do escopo:**
  - destinos de rede (S3, SFTP, WebDAV, Webhook);
  - `ArtifactHashStore` em SQLite;
  - LaunchAgent;
  - binário `kage`.

### T09: Calendário: RRULE, fusos, links e deduplicação (sem OAuth) · Marco 3, fatia 1
- **Status:** ✅ concluída · **Lote 3** · **Commit:** `0393d28` (integrado em `6730118`). 57 testes no calendar. Dependências `regex`/`url` fora da tabela da RFC 07 §1 (estão na RFC 05 §8): desvio registrado. · **Depende de:** nada.
- **Área:** `crates/modules/kage-mod-calendar/**`.
- **Exceções:** nenhuma.
- **Ler:** RFC 05 §3.1–§3.5, §4.5, §9.1; ADR-0008.
- **Critérios de aceite:**
  1. `RecurrenceExpander` (`rrule`) trata `RRULE`, `RDATE`, `EXDATE` e instâncias movidas por `RECURRENCE-ID`.
  2. Mapa de TZID do Windows para IANA:
     - subconjunto do CLDR `windowsZones` com, no mínimo, as Américas e a Europa;
     - teste `E. South America Standard Time` → `America/Sao_Paulo`.
  3. `MeetingLinkExtractor` reconhece Meet, Zoom, Teams, Webex e Whereby:
     - procura na localização, na descrição (inclusive HTML) e nas notas;
     - segue a ordem de prioridade da RFC;
     - remove parâmetros de rastreio.
  4. Deduplicação entre fontes pelas 3 chaves da §3.5, com a política de merge.
  5. `ICalFeedProvider` lê um `.ics` **local** e implementa `CalendarProvider::list_events`. Fixtures:
     - semanal com `EXDATE`;
     - instância movida;
     - dia inteiro;
     - TZID do Windows;
     - link do Teams em HTML.
- **Fora do escopo:**
  - OAuth (Google, Outlook), CalDAV, `.ics` remoto;
  - EventKit;
  - cache SQLite;
  - `MeetingAutomationEngine`.

### T10: `SpeechAnalyzer` (macOS 26) como backend do Apple Speech · Marco 1, fatia 3
- **Status:** ⏳ pronta, aguardando hardware · **Lote 3** · **Commit:** `b87b6a8` (integrado em `ec695f4`). ABI do Speech sobe para v2; revisor independente sem achados bloqueantes. Roteiro: [`como-testar.md` §2j](como-testar.md). · **Depende de:** T02 integrada (compartilham `kage-core-stt`).
- **Área:**
  - `native/macos-bridge/Sources/KageMacSpeech/**`;
  - `native/macos-bridge/include/kage_mac_speech.h` e `native/macos-bridge/Sources/KageMacFFI/include/kage_speech_types.h`;
  - `crates/core/kage-core-stt/src/apple.rs`.
- **Exceções:** `native/macos-bridge/Package.swift`, só se for preciso subir a plataforma mínima do target ou adicionar um framework.
- **Ler:** RFC 02 §3.1–§3.6; o `AppleSpeechEngine.swift` atual; a armadilha "Apple Speech" no handoff (uma tarefa por processo, `erro 301`).
- **Critérios de aceite:**
  1. Backend `SpeechAnalyzer` + `SpeechTranscriber` com `#available(macOS 26, *)` e fallback automático para o `SFSpeechRecognizer`.
     - A seleção usa `AppleSpeechBackend::{Auto, Analyzer, Legacy}`, com padrão `Auto` e override pela variável `KAGE_APPLE_SPEECH_BACKEND`.
     - A interface Rust (`StreamingSttSession`) não muda.
  2. Checagem de assets (`AssetInventory`) **sem baixar nada implicitamente**. Locale sem asset dá um erro claro, que diz como instalar.
  3. ABI: a versão sobe se o contrato C mudar, e há um teste Rust de compatibilidade de versão.
  4. Passam `swift build --package-path native/macos-bridge`, o clippy com `--features macos-live` e o `verify-boundaries` (sem AppKit).
  5. O relatório traz um roteiro de hardware para o mantenedor:
     - `live_probe` com `KAGE_APPLE_SPEECH_BACKEND=analyzer` e com `legacy`;
     - comparação de latência e precisão;
     - conferir se a regra de uma tarefa por processo continua valendo.
- **Fora do escopo:** permitir sessões paralelas no `SequentialRecognizer`, que depende do resultado em hardware.

### T11: `SecretVault`: `PortableAgeVault` + `OsKeyringVault` · Marco 2, fatia 1
- **Status:** ✅ concluída · **Lote 2** · **Depende de:** T06 integrada. · **Commit:** `cf35352` (integrado em `6f4c0dc`). Testes de Keychain `#[ignore]` (mantenedor roda).
- **Área:** `crates/core/kage-core-storage/src/vault/**` (novo).
- **Exceções:** no `Cargo.toml` e no `src/lib.rs` do storage, só as dependências (`age`, `keyring`, `zeroize`) e o `pub mod vault;`.
- **Ler:** RFC 06 §6 (modos Installed/Portable, `secrets.vault.age`); a trait `SecretVault` em `kage-core-bus/src/lib.rs`; RFC 05 §5.
- **Critérios de aceite:**
  1. `PortableAgeVault` grava em `<root>/_system/secrets.vault.age`, cifrado com `age` (passphrase ou X25519, conforme a RFC).
     - A escrita é atômica.
     - Os segredos ficam em `Zeroizing`.
     - Testes: ida e volta; senha errada dá um erro tipado; os bytes do arquivo **não contêm** o segredo em claro.
  2. `OsKeyringVault` usa `keyring` v3, com um service name por perfil.
     - Testes que tocam o Keychain ficam `#[ignore]`, com o motivo "pede permissão do Keychain; o mantenedor roda", e entram no roteiro do relatório.
  3. O `Debug` e o `Display` dos tipos de segredo nunca mostram o valor (teste).
  4. A escolha entre os dois cofres segue o modo de execução (portátil × instalado) da RFC 06.
- **Fora do escopo:** usar o cofre nos clientes BYOK (onda 2).

### T12: RFC 08: Workflows (somente documento) · Marco 2, fatia 4
- **Status:** ✅ concluída · **Lote 1** · **Depende de:** nada. · **Commit:** `762fbba` (integrado em `a8d15d4`) A T08 (lote 3) depende desta.
- **Área:** `docs/rfcs/08-workflows.md` (novo).
- **Exceções:** nenhuma. O link a partir da RFC 07 e do `docs/rfcs/README.md` fica com o orquestrador.
- **Ler:**
  - RFC 07 §6.1.2 (decisão de 2026-12-06);
  - RFC 04 §3.4;
  - DDL de `export_jobs`/`export_runs`/`export_artifact_hashes`/`pipeline_jobs` (RFC 07 §3.3);
  - a skill `.agents/skills/create-rfc`.
- **Critérios de aceite:**
  1. Segue o formato das RFCs do repositório: status *Draft*, contexto, alternativas, especificação, riscos e plano de testes.
  2. Especifica:
     - os gatilhos: cron, fim de sessão, tag, evento de calendário e manual;
     - os passos encadeados: resumir, converter, exportar, prompt LLM e webhook;
     - o formato TOML, com JSON Schema;
     - a durabilidade via `pipeline_jobs`;
     - a idempotência;
     - os segredos só no `SecretVault`;
     - como `export_jobs` vira um tipo de workflow (migração).
  3. Respeita a fronteira: o motor fica no anel externo e o core não conhece workflows.
  4. As decisões que cabem ao mantenedor aparecem como "Perguntas em aberto", sem decidir no lugar dele.

---

## Próximo: onda 2 (critérios de aceite AINDA POR DETALHAR; não abrir antes)

Antes de despachar qualquer uma, o orquestrador (ou o mantenedor) escreve para cada tarefa a mesma ficha da onda 1: área de arquivos, exceções, "Ler", critérios de aceite e fora do escopo. Sem essa ficha, o subagente não tem critério de parada.

| ID | Tarefa | Depende de |
|---|---|---|
| T13 | Emissor `DocumentIr` → Typst + DOCX (`docx-rs`) + `kage convert` (binário `apps/cli`) | T03, T04 |
| T14 | `SqliteRouterJobQueue` (`impl DurableJobQueue`) + `ArtifactHashStore` em SQLite | T05, T06, T08 |
| T15 | Summarizer persistindo via `update_summary` + clientes LLM BYOK (Anthropic/OpenAI/Gemini/Ollama) com o cofre | T06, T07, T11 |
| T16 | Idioma por canal (`--lang-remote`) + "bleed gate" (mic captando o alto-falante sem fone) | T01 (merge em `main.rs`) |
| T17 | `kage-worker-stt` (Whisper `whisper-rs`, IPC stdin/stdout, `idle_shutdown_secs`) usando o `ModelManager` | T02 |
| T18 | `kage-core transcribe --session <id>` (retranscrever) | T01, T06 |
| T19 | Logs estruturados (`tracing`) com redação de segredos em `AppRuntimeDirs.logs_dir` | — |
| T20 | CI mínimo (Linux: test + boundaries sem Swift) e diagramas em `docs/architecture/diagrams/` | — |
| T21 | Isolar o motor PDF num worker/sidecar com timeout, limite de memória e `comemo::evict` (limites do Typst registrados na T04; RFC 07 risco #7) | T04, T13 |
| T22 | Follow-ups da T10: subcomando para `install_locale_assets`, mostrar o backend em uso no `live_probe`/`record`, mensagem de `ensure_speech_ready` que cite o analyzer, corrigir o vazamento de `SpeechAnalyzer` quando a finalização falha, e tratar fala vazia como final vazio | T10 validada em hardware |

### Proposta de divisão em lotes de 4 (para o mantenedor aprovar; **não executada**)

O critério é o mesmo da onda 1: nenhuma tarefa de um lote edita o mesmo arquivo que outra.

| Lote | Tarefas | Por quê |
|---|---|---|
| **4** | T13, T14, T17, T20 | Áreas disjuntas: conversor + `apps/cli` (T13); storage e filas (T14); crate nova do worker STT (T17); CI e docs (T20) |
| **5** | T15, T16, T21 | T15 mexe no summarizer e usa o cofre (só leitura do storage); T16 na CLI (`record`); T21 no conversor (depois da T13) |
| **6** | T18, T19, T22 | As três mexem na `kage-core-cli` (`main.rs`, `live.rs`) e T18 também no storage: ficam juntas só se o orquestrador isolar cada área, senão viram 3 lotes de 1 ou 2 |

Pontos que pedem decisão do mantenedor **antes** do lote 4:
- **T14 e a fronteira do core:** o `ArtifactHashStore` é uma trait do `kage-mod-scheduler` (anel externo). Uma implementação em SQLite dentro de `kage-core-storage` faria o core depender de um módulo, o que é proibido. Opções: (a) mover a trait para o core (`kage-core-bus`); (b) o storage expõe só as tabelas e a implementação mora no módulo, sem `rusqlite`; (c) deixar o `ArtifactHashStore` em SQLite fora da T14.
- **T15 e os clientes LLM BYOK:** a T05 definiu que eles ficam "em outra crate"; falta decidir o nome e o lugar dela (por exemplo, `kage-mod-llm`).
- **T10:** o resultado do hardware decide se o `SequentialRecognizer` pode virar paralelo (fora do escopo da T10).
- **Whisper:** fixar uma SHA-256 oficial, se quiser incluí-lo no catálogo da T02 (pendência do lote 2); a T17 depende disso.
- **Perguntas em aberto da RFC 08 §6:** escopo da 1ª implementação, schema separado e HMAC de webhook (decide a T14 e a camada de workflows).

## Concluídas

| ID | Tarefa | Commit |
|---|---|---|
| — | Marco 0, fatias 1–3; fatia 4: `record`, fila "ao vivo quando livre", recuperação de crash | ver o diário no [`MEMORY.md`](../../MEMORY.md) |
