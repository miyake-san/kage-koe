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

A T10 (`SpeechAnalyzer`) foi validada em hardware em 2026-12-18; as 12 estão ✅.

Dentro de um lote, nenhuma tarefa edita o mesmo arquivo que outra. Os lotes rodam **em sequência**: cada um parte do resultado integrado do anterior. Prompts e protocolo em [`prompt-paralelo.md`](prompt-paralelo.md).


| Lote  | Tarefas            | Observação                                                                              |
| ----- | ------------------ | --------------------------------------------------------------------------------------- |
| **1** | T01, T06, T05, T12 | T12 (RFC 08) vem antes da T08, que lê o formato de workflows                            |
| **2** | T02, T03, T07, T11 | T02 parte da T01 (`main.rs`); T03 antes da T04 (conversor); T11 depois da T06 (storage) |
| **3** | T04, T08, T09, T10 | T04 parte da T03; T08 lê a RFC 08; T10 parte da T02 (`kage-core-stt`)                   |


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

- **Status:** ✅ concluída · **Validada em hardware 2026-12-18:** `live_probe` 60 s com o SpeechAnalyzer (14 de 14 ao vivo, 0 erros) e com o SFSpeechRecognizer (11 de 11, 0 erros). · **Lote 3** · **Commit:** `b87b6a8` (integrado em `ec695f4`). ABI do Speech sobe para v2; revisor independente sem achados bloqueantes. Roteiro: [`como-testar.md` §2j](como-testar.md). · **Depende de:** T02 integrada (compartilham `kage-core-stt`).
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

## Onda 2: lote 4 integrado (2026-12-15); lotes 5 e 6 com a ficha escrita só ao abrir cada um

**Lote 4 concluído:** T13 ✅, T14 ✅, T17 ⏳ hardware, T20 ⏳ primeiro run do CI. Checagens verdes na árvore final. **Pendências que o lote deixou** (nenhuma bloqueia o lote 5):
- **Fila durável sem consumidor:** nenhum código de produção chama `claim`/`claim_due_jobs`; o único produtor real é a outbox `summarize_session`; não há API de reprocesso de `dead_letter`; o SQL de `router_jobs` usa `max_attempts` 12 e o `ResilientRouter` cria jobs com 5; `recover_on_startup` só roda no `kage-core doctor`.
- **Contrato de `DurableJobQueue`:** `lease_until_ms` com duplo uso, sem fencing de posse nos `mark_*`, chave `exec-{now_ms}` que colide (T14). **→ T25.**
- **Interação sem teste:** o `claim_due_jobs` manda para `dead_letter` o job com lease esgotado, mas o `requeue_stale_jobs` (via `kage-core doctor`) devolve a `pending` sem olhar `attempts`; em sequência, o job volta e `attempts` passa de `max_attempts`. **→ T25.**
- **`AGENTS.md` §2** não listava `kage-worker-stt`. **Corrigido em 2026-12-15.** O comentário de `0002_router_pipeline_summaries.sql` ainda diz que o `SqliteRouterJobQueue` "fica para a onda 2" (migração imutável, fica como está).
- **`ProviderFailure`** sem variante "indisponível" (a falha fatal do Whisper vira `Transient`); `InvalidRequest` bloqueia o failover (T17). **→ T25.**
- **Estrutura:** `RichDoc` a promover ao `ir.rs` (T13) **→ T27**; crate `kage-worker-protocol` para desfazer o ciclo stt ↔ worker e mover `whisper.rs` para o binário (T17) **→ T26**.
- **AGENTS.md §3 × código:** em `ingest.rs::run` o bloco chega ao `AnalysisSink` (VAD síncrono, STT enfileirado) antes do `write_interleaved` da mesma iteração, e o sink roda sem `catch_unwind`. **Texto do §3 explicitado em 2026-12-15; o código fica com a T24.**
- **Manifestos:** 6 dependências declaradas e não usadas (scheduler→storage/converter, voice-studio→stt, dictation→audio/stt, mcp→storage); `.github/dependabot.yml` para as ações; ações por SHA.
- **Flake observado uma vez:** `session_store::tests::rebuilds_index_from_disk_when_database_is_lost` ("disk I/O error"); passou nas reexecuções e na suíte completa.

Antes de despachar qualquer tarefa, o orquestrador escreve a ficha dela (área de arquivos, exceções, "Ler", critérios de aceite, fora do escopo). Sem ficha, o subagente não tem critério de parada. As fichas do **lote 4** (T13, T14, T17, T20) estão abaixo. As dos lotes 5 e 6 dependem do código que o lote anterior vai criar (por exemplo, o ponto de montagem do `apps/cli` e a trait do `ArtifactHashStore`), então o orquestrador as escreve ao abrir cada lote, partindo da linha da tabela.

**Ordem dos lotes (sequencial; dentro do lote, em paralelo):** 4 → 5 → 6. Ordem de integração do lote 4: T14, T17, T13, T20 (a T14 mexe no core e é a que mais pode conflitar; a T20 só toca em arquivos novos).


| ID  | Tarefa                                                                                                                                                                                                                                                                          | Depende de               |
| --- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------ |
| T13 | Emissor `DocumentIr` → Typst + DOCX (`docx-rs`) + `kage convert` (binário `apps/cli`)                                                                                                                                                                                           | T03, T04                 |
| T14 | `SqliteRouterJobQueue` (`impl DurableJobQueue`) + `ArtifactHashStore` em SQLite                                                                                                                                                                                                 | T05, T06, T08            |
| T15 | Summarizer persistindo via `update_summary` + clientes LLM BYOK (Anthropic/OpenAI/Gemini/Ollama) com o cofre                                                                                                                                                                    | T06, T07, T11            |
| T16 | Idioma por canal (`--lang-remote`) + "bleed gate" (mic captando o alto-falante sem fone)                                                                                                                                                                                        | T01 (merge em `main.rs`) |
| T17 | `kage-worker-stt` (Whisper `whisper-rs`, IPC stdin/stdout, `idle_shutdown_secs`) usando o `ModelManager`                                                                                                                                                                        | T02                      |
| T18 | `kage-core transcribe --session <id>` (retranscrever)                                                                                                                                                                                                                           | T01, T06                 |
| T19 | Logs estruturados (`tracing`) com redação de segredos em `AppRuntimeDirs.logs_dir`                                                                                                                                                                                              | —                        |
| T20 | CI mínimo (Linux: test + boundaries sem Swift) e diagramas em `docs/architecture/diagrams/`                                                                                                                                                                                     | —                        |
| T21 | Isolar o motor PDF num worker/sidecar com timeout, limite de memória e `comemo::evict` (limites do Typst registrados na T04; RFC 07 risco #7)                                                                                                                                   | T04, T13                 |
| T22 | Follow-ups da T10: subcomando para `install_locale_assets`, mostrar o backend em uso no `live_probe`/`record`, mensagem de `ensure_speech_ready` que cite o analyzer, corrigir o vazamento de `SpeechAnalyzer` quando a finalização falha, e tratar fala vazia como final vazio | T10 validada em hardware |
| T23 | Ligar o `kage-worker-stt` à CLI: `kage-core transcribe --engine whisper` (e `record`, se couber), com o idioma por canal da T16 | T16, T17 |
| T24 | Anti-perda no `ingest.rs` (AGENTS.md §3): escrever o bloco no `.wav.part` antes de entregá-lo ao `AnalysisSink`, isolar pânico do sink (`catch_unwind`: a análise é desligada e a gravação continua, com evento no bus) e testes para as duas garantias | — |
| T25 | Contrato de `DurableJobQueue`: separar `now_ms` do prazo do lease em `claim_due_jobs`, fencing de posse nos `mark_*`, chave de idempotência sem colisão, `requeue_stale_jobs` respeitando `attempts`/`max_attempts` (e um único `max_attempts` padrão), `ProviderFailure::Unavailable` (não abre o circuito por 10 min e não bloqueia o failover) e a falha fatal do Whisper migrada para ela | T14, T17 |
| T26 | Crate `kage-worker-protocol` (core) com o protocolo IPC: `kage-core-stt` e `kage-worker-stt` dependem dela, o ciclo stt ↔ worker some e o `whisper.rs` fica só no binário do worker | T17 |
| T27 | Promover o `RichDoc` da T13 ao `ir.rs` (IR estruturado da RFC 04 §3.3.1): `markdown.rs` produz o IR rico, os emissores Typst/DOCX o consomem, sem uma segunda leitura do Markdown | T13, T21 |
| T28 | Análise (VAD/STT) num thread próprio com canal limitado (RFC 01 §3.3), para que um `AnalysisSink` lento nunca atrase a drenagem dos anéis; a CLI passa a mostrar `analysis_disabled` | T24 |
| T29 | Campo `language` no `TranscriptSegment` (bus, storage v4, CLI e STT) | T16 |
| T30 | Checkout do CI sem `actions/checkout` (repositório SHA-256) | T20 |
| T31 | Linha do tempo da análise igual à do arquivo (trilha que começa ou volta atrasada) | T28 |
| T32 | Descartar finais sem texto falado (`"."`, `[BLANK_AUDIO]`) | — |
| T33 | Watchdog do áudio do sistema ocioso (recuo e saída mais limpa) | — |
| T34 | `speech status` pede a permissão quando ainda não foi pedida | T32 |
| T35 | Trocar `serde_yml`/`libyml` (alertas Dependabot #1 e #2, sem correção) por `serde-saphyr` no converter e no summarizer | — |
| T37 | Pendências da CLI e do STT: `stream_notice` na lib (testes no CI Linux), comentário de `needs_tcc`, `SequentialStats.finals` sem finais sem fala | T32, T33 |
| T38 | Core de áudio: escrever no disco entre os pedaços de uma lacuna longa e compensar o atraso do reamostrador da análise | T31 |
| T39 | Remover as 6 dependências declaradas e não usadas; `actions/cache` com Node 24 | — |
| T40 | Microfone segue o dispositivo de entrada padrão do macOS, headset incluído, também durante a gravação | — |
| T41 | VAD de energia não pode parar de detectar fala com som contínuo | — |
| T42 | Aviso quando o áudio do sistema vira zero absoluto no meio da sessão | — |
| T43 | Assinatura e instalação do app no macOS (scripts) | — |
| T44 | Ator de sessão: consome o `CommandBus` e monta a gravação para o app | T45, T46 |
| T45 | Detalhe da sessão e marcadores no storage | — |
| T46 | Leitura do `config.toml`; Silero, idioma e mic pela configuração | — |

### Divisão em lotes (aprovada pelo mantenedor em 2026-12-15; o lote 4 começa agora)

O critério é o mesmo da onda 1: nenhuma tarefa de um lote edita o mesmo arquivo que outra.


| Lote  | Tarefas            | Por quê                                                                                                                                                            |
| ----- | ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **4** ✅ | T13, T14, T17, T20 | Áreas disjuntas: conversor + `apps/cli` (T13); storage e filas (T14); crate nova do worker STT (T17); CI e docs (T20)                                              |
| **5** ✅ | T15, T16, T21, T24, T25 | T15 mexe no summarizer e na crate nova `kage-mod-llm`; T16 na CLI (`record`); T21 no conversor (depois da T13); T24 só no `kage-core-audio/src/ingest.rs`; T25 no router, em `router_jobs.rs` e no mapeamento de erro do `whisper_worker.rs`. Integração: T24 e T25 primeiro, porque a `ProviderFailure` nova pode exigir ajuste na T15 |
| **6** ✅ | T18, T19, T22, T23, T26, T27, T28 (+ T29, T30) | T18, T19, T22 e T23 mexem na `kage-core-cli` (`main.rs`, `live.rs`) e a T18 também no storage: o orquestrador isola uma área por tarefa; se não der, viram lotes de 1 ou 2 (a decidir ao abrir o lote 6). T26 mexe em stt/worker e T27 no conversor (depois da T21) |


Decisões do mantenedor (2026-12-15), registradas antes do lote 4:

- **T14 e a fronteira do core:** o `ArtifactHashStore` é uma trait do `kage-mod-scheduler` (anel externo). Uma implementação em SQLite dentro de `kage-core-storage` faria o core depender de um módulo, o que é proibido. Opções: (a) mover a trait para o core (`kage-core-bus`); (b) o storage expõe só as tabelas e a implementação mora no módulo, sem `rusqlite`; (c) deixar o `ArtifactHashStore` em SQLite fora da T14.
  - **Decidido: (a).** A trait `ArtifactHashStore` (com `ArtifactKey`, `ArtifactRecord` e um erro próprio) sobe para `kage-core-bus`; o `kage-core-storage` a implementa em SQLite; o scheduler passa a só consumir a trait do bus. Entra na T14.
- **T15 e os clientes LLM BYOK:** a T05 definiu que eles ficam "em outra crate"; falta decidir o nome e o lugar dela (por exemplo, `kage-mod-llm`).
  - **Decidido:** crate nova `crates/modules/kage-mod-llm` (anel externo). Entra na T15 (lote 5).
- **T10:** o resultado do hardware decide se o `SequentialRecognizer` pode virar paralelo (fora do escopo da T10).
  - **Decidido:** de acordo; fica fora da T10 e da onda 2 (depende do hardware).
- **Whisper:** fixar uma SHA-256 oficial, se quiser incluí-lo no catálogo da T02 (pendência do lote 2); a T17 depende disso.
  - **Decidido:** seguir com a fonte oficial. O SHA-256 foi lido dos ponteiros Git LFS do repositório `ggerganov/whisper.cpp` no Hugging Face e conferido com a página `blob` do mesmo arquivo (2026-12-15; nenhum binário foi baixado): `ggml-large-v3-turbo-q5_0.bin` = `394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2`, 574.041.195 bytes; `ggml-tiny.bin` (testes rápidos) = `be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21`, 77.691.713 bytes. URL: `https://huggingface.co/ggerganov/whisper.cpp/resolve/main/<arquivo>`. Entra no catálogo pela T17.
- **Perguntas em aberto da RFC 08 §6:** escopo da 1ª implementação, schema separado e HMAC de webhook (decide a T14 e a camada de workflows).
  - **Decidido pelo orquestrador, por delegação** (detalhe na RFC 08 §6): 1ª implementação só com o passo `export`; schema JSON separado só quando o motor existir; HMAC opcional no webhook (10 s, 3 tentativas). O motor de workflows não está na onda 2.

Decisões sobre as pendências do lote 4 (2026-12-15, delegadas pelo mantenedor ao orquestrador; registro também na RFC 07 §6.1.1):

- **`AGENTS.md` §2:** passa a listar `kage-worker-stt` no Anel Interno. **Aplicado.**
- **`AGENTS.md` §3:** a garantia fica explícita ("bloco no `.wav.part` antes da análise; falha ou pânico da análise não para a gravação"). Hoje o `ingest.rs` entrega o bloco ao sink antes do disco, e um pânico do VAD derrubaria a thread de ingestão. **Texto aplicado; o código fica com a T24.**
- **PDF sem timeout:** a T21 continua no lote 5; até ela, `kage convert` só com Markdown próprio.
- **Contrato de `DurableJobQueue` e `ProviderFailure`:** corrigir agora, enquanto a fila não tem consumidor (T25).
- **Dependências fora da tabela da RFC 07:** `libc`, `serde_json` e o protocolo IPC da T17 ficam como estão. O ciclo stt ↔ worker e o `RichDoc` paralelo ao IR são desfeitos (T26 e T27).
- **`opt-level = 3` do Typst:** **aplicado** no `Cargo.toml` da raiz para 9 crates (`typst-eval`, `-layout`, `-library`, `-realize`, `-pdf`, `-syntax`, `krilla`, `rustybuzz`, `ttf-parser`). `emit_pdf` em debug: de 8,00 s para 0,61 s; o primeiro build fica cerca de 20 s mais longo.

### Lote 6 (aberto em 2026-12-16): sublotes e fichas

O mantenedor pediu o lote 6 e o campo `language` no `TranscriptSegment` (T29). Várias tarefas mexem nos mesmos arquivos da CLI, então o lote roda em **3 sublotes sequenciais**, cada um com áreas disjuntas:

| Sublote | Tarefas | Por quê |
|---|---|---|
| **6a** ✅ | T29, T27, T19, T30 | A T29 mexe no bus, no storage e em todo ponto que constrói `TranscriptSegment`; as outras não encostam nesses arquivos |
| **6b** ✅ | T18, T22, T26 | Partem do campo `language` integrado. T18: `transcribe.rs`/`transcription.rs` + storage; T22: `apple.rs`, ponte Swift, `live.rs`; T26: crate nova + `whisper_worker.rs`. `main.rs` (T18 e T22) tem conflito só de adição |
| **6c** ✅ | T23, T28 | T23 mexe no `transcribe` depois da T18; T28 no `ingest.rs` e no `record.rs` |

As fichas do 6b e do 6c são escritas ao abrir cada sublote. Ordem de integração do 6a: **T30, T29, T27, T19**.

**Sublote 6a integrado (2026-12-16):** T30 `7795dde`, T29 `c9d9785`+`d4a4ce9`, T27 `96e38b9`, T19 `db4e9ec`+`3dff339`. Checagens verdes (616 testes, 0 falhas, 7 ignorados). Ordem de integração do **6b: T26, T22, T18**.

**Lote 6 concluído (2026-12-16):** 6a, 6b e 6c integrados; checagens verdes na árvore final (657 testes passaram, 0 falharam, 9 ignorados; `swift build` ok). ✅ T19, T26, T27, T28; ⏳ hardware T18, T22, T23, T29; ⏳ GitHub T30. Sem revisores independentes neste lote (o limite de uso apertou; os subagentes cobriram os critérios com testes e o orquestrador conferiu a migração v4 e o escape do HTML da T27). **Pendências que o lote deixou:**
- **CI:** o checkout novo (T30) e o código só-Linux da T21 só rodam depois do push; o job `macos` depende de runner disponível.
- **Whisper real:** o `WhisperEngine` nunca compilou (sem `cmake`); T17, T26 e T23 dependem do roteiro §2k/§2s. **Resolvido em 2026-12-18** (§2r).
- **Testes com `macos-live`:** o binário de teste não acha `libswift_Concurrency.dylib` (falta `-rpath /usr/lib/swift` no `build.rs` da `kage-core-cli`); hoje roda com `DYLD_FALLBACK_LIBRARY_PATH=/usr/lib/swift`.
- **Retranscrição:** não reagenda o resumo; um crash no meio da troca pode deixar disco e índice divergentes até a reindexação (`doctor` não avisa).
- **Whisper:** marcadores como `[BLANK_AUDIO]` não são filtrados; o worker só é procurado ao lado do executável (não em `target/release` quando roda de `target/debug`).
- **Apple Speech:** uma `CancellationError` externa no analyzer não emite final (a fila espera o prazo).
- **Logs:** só a CLI está instrumentada; `record`/`transcribe` sem ids de sessão e contagens.

**Push do lote 6 (2026-12-18, aprovado pelo mantenedor):** `origin` em `2db8258`. CI run 50289365775 **verde** nos dois jobs (Linux 8 min, macOS 2 min): checkout SHA-256 (T30) e código só-Linux da T21 confirmados. Aviso não bloqueante: `actions/cache@v4` ainda declara Node 20.

### Hardware em 2026-12-18 (roteiros §2o a §2r)

| Roteiro | Resultado |
|---|---|
| §2o LLM real (T15), Gemini | Keychain lido (o macOS pediu a senha das chaves "login", esperado) e HTTP feito; o Gemini respondeu **503 "high demand"**, classificado como `Transient` (correto). O teste usa `max_retries: 0`, então falhou. Falta só o caminho feliz: repetir mais tarde ou com outro modelo/provedor. |
| §2p `speech status/install` (T22) | `install pt-BR` ok ("✓ assets instalados"); mensagem do `ja-JP` sem assets correta e o áudio gravado mesmo assim. `status` mostra "permissão ainda não pedida" enquanto o `kage-core` não pediu a permissão (o binário tem identidade TCC própria) → **T34**. |
| §2p/§2j `live_probe` analyzer × legacy (T10, T22) | **SpeechAnalyzer:** 14 de 14 ao vivo, 0 erros, sem `[erro 1110]` nem linhas vazias no silêncio. **SFSpeechRecognizer:** 11 de 11, 0 erros. **T10 validada.** |
| §2p `record --lang pt-BR --lang-remote en-US` (T16, T29) | Cabeçalho "Você SpeechAnalyzer · Remoto SFSpeechRecognizer": o `auto` caiu no legado para o `en-US` sem assets, como previsto. `language: "pt-BR"` gravado nos segmentos; o `en-US` não apareceu porque o remoto não teve final com texto. |
| §2p `--json record` (T28) | `analysis_disabled: null`, `analysis_dropped_ms: 0`, `dropped_frames: 0`; parada com Ctrl+C em 84 s, `completed`. |
| §2q retranscrição (T18) | `transcript.prev.json` criado, `search` acha as sessões, id inexistente dá a mensagem certa. **T18 validada.** |
| §2r Whisper na CLI (T17, T26, T23) | `whisper-metal` **compilou pela 1ª vez** (25 s); `models download whisper-tiny` ok; `transcribe <arquivo>` e `--session` com `--engine whisper` ok; nenhum worker vivo depois. **T17, T23 validadas.** |

**Achados (viram o lote 7 proposto):**
- **Linha do tempo da análise deslocada (T31, importante).** Na sessão `1b0b6fba` (`record --json`), os 4 segmentos do `SystemAudio` gravados ao vivo ficaram **8,96 s adiantados** em relação ao arquivo: ao vivo 10.400 / 17.088 / 33.792 / 42.304 ms; Whisper no `audio.flac` 19.360 / 26.048 / 42.752 / 51.264 ms. O `LocalMic` bate nos dois (79.552 ms). O tap do sistema só entregou o 1º frame ~9 s depois do início (3 `StreamRestarted "sem frames"`). No disco, o `DualTrackAligner` completa a trilha atrasada com silêncio; na análise, o `fill_gap_before` só age a partir do 2º pacote (`next_host_ns` começa `None`) e o `stream_ms` conta do 1º frame real. Efeito: timestamps ao vivo errados (`transcript.json`, `live_probe`) e o bleed gate (T16) comparando janelas deslocadas. O arquivo está certo.
- **Segmento só com pontuação (T32).** Os dois motores gravaram um final `"."` de 0 a 7 s no mic.
- **Watchdog do tap ocioso (T33).** Sem nada tocando, o tap do sistema não entrega frames e o watchdog reconstrói o Aggregate Device a cada ~3 s; as linhas `[captura] StreamRestarted` poluem a saída de toda sessão.
- **`speech status` antes da 1ª permissão (T34).** Mostra "permissão ainda não pedida" e nenhum idioma, mesmo depois do `install`.

### Lote 7 (aprovado pelo mantenedor em 2026-12-18): correções do hardware

| Tarefa | Área | Por quê junto |
|---|---|---|
| **T31** | `kage-core-audio/src/ingest.rs`, `dsp.rs` | Áreas disjuntas: core de áudio (T31), filtros de texto da CLI (T32), ponte Swift + exibição de eventos (T33), `live.rs` do `speech status` (T34). T32 e T34 tocam em `live.rs` em funções diferentes: T34 integra depois da T32 |
| **T32** | `kage-core-cli`: `recording.rs`, `transcription.rs`, `transcribe.rs`, `live.rs` (filtro), `examples/live_probe.rs` | |
| **T33** | `native/macos-bridge/.../ProcessTapCapture.swift`; exibição de `StreamRestarted` em `record.rs` e `examples/live_probe.rs` | |
| **T34** | `kage-core-cli/src/live.rs` (só o `speech status`) | |

**Lote 7 integrado (2026-12-20):** T32 `167d82b`, T34 `b6a9069`, T33 `263609b`, T31 `8f08168` + `a9b5d24` (correções da revisão). Todas ⏳ hardware (roteiro [`como-testar.md` §2t](como-testar.md)). Revisor independente na T31 (core de áudio): 1 bloqueante (conteúdo real chegando à análise antes do disco quando o alinhador acolchoava uma trilha fora da taxa do disco) e 1 importante (zeros do sistema parado disputando a fila da análise do mic), os dois corrigidos pelo subagente antes da integração. T32, T33 e T34 sem revisor (CLI e exibição, cobertas por testes). **Pendências que o lote deixou:**
- **Worktrees do Agent tool** nascem agora da `main` do `origin` (`6f5082a`, merge do PR #1, árvore igual à `2db8258`): o passo 0 com `--ff-only` falha. Os 4 subagentes moveram a própria branch para a base do lote (`git switch -C <branch> miyake-san/chore-rust-workspace-setup`), sem perda. O briefing passa a usar esse comando.
- **T31:** o silêncio de lacunas longas ainda fica inteiro em `disk_out`/`analysis_out` até o próximo `push` (até 30 min quando as duas trilhas param juntas); escrever no disco entre os pedaços resolveria. O atraso do reamostrador da análise (~10 ms) pode ser compensado com `output_delay()`. Uma trilha que atrasa a entrega mais de `max_track_lead_ms` sem parar de capturar continua deslocada (desfazer exigiria descartar áudio).
- **T32:** o "reconhecidas X de Y" do `record` (`SequentialStats.finals`, em `kage-core-stt`) ainda conta os finais sem fala; um marcador no meio de texto real fica no texto.
- **T33:** os 7 testes do `stream_notice` só rodam com `macos-live` (fora do CI Linux); promover o módulo para a lib os levaria ao CI. Com o recuo, o `stalled_ms` das reconstruções ociosas chega a 30.000.
- **T34:** o comentário de `Command::needs_tcc` no `main.rs` ainda diz que o `speech` só consulta.
- **Suíte do workspace** ficou mais lenta (o subagente da T31 mediu mais de 10 min com a máquina carregada).

### Lote 13 (aprovado pelo mantenedor em 2026-12-30): empacotar e validar

**Lotes 11, 12 e 13 mergeados na `main` em 2026-12-30** pelo **PR #6 (`b038219`)**. **Ordem:** só a T51. Base: `miyake-san/onda2-lote13`, âncora `onda2-lote13-base`. O aceite em hardware é do mantenedor, num roteiro único.

### T51: Bundle completo · Marco 1 (app)

- **Status:** ⏳ aceite do mantenedor, etapas 4 e 5 do [`como-testar.md` §2x](como-testar.md) (etapas 1 e 2 ✅ em 2026-12-30: instalado com o certificado local; o `doctor` mostra Silero v5 e a ONNX Runtime do bundle carregada; etapa 3 ✅ no mesmo dia, pelo relato do mantenedor: "passou") · commits `f53dc5f`, `4f7774e`, `abed4b2`, `6d5f2d2`, `72ae2c9` · **Lote 13** · **Depende de:** T43 a T50 (integradas). Revisor independente em 1 rodada, sem nada que impeça instalar ou gravar; os 5 menores foram corrigidos em `72ae2c9`, lidos pelo orquestrador, sem nova rodada.
- **Regra final da biblioteca:** no build de bundle, a ONNX Runtime só carrega se ela e cada pasta até o `.app` forem do root, sem escrita alheia, sem ACL, sem link e no volume de `/Applications` (`library_trust.rs`). Aberta pelo inode conferido. **Sem exceção para assinatura ad hoc**: o bundle recém-montado usa o VAD de energia até ser instalado.
- **Limite aceito pelo mantenedor em 2026-12-30:** o `setup-macos-codesign.sh` libera a chave ao `codesign`; um programa do usuário pode assinar algo com a mesma identidade e herdar a permissão do microfone. Alternativa recusada: pedir a senha da chave a cada instalação (um programa assim já lê as gravações em `~/Meetings`).
- **Pendências (nenhuma impede o uso):**
  - **Achado do aceite:** abrir o app pelo Finder não mostra nada além do ícone na barra, e o mantenedor achou que não tinha aberto. Proposta, à espera da decisão dele: o clique no app abre a janela principal, pelo mesmo porteiro.
  - Licenças da ONNX Runtime e do Silero fora do bundle: obrigatórias antes de distribuir o app.
  - O worker do Whisper não passa pela regra do root; o app não o usa.
  - `fetch-vad-assets.sh` baixa o Silero do `master`: um download futuro pode divergir do SHA-256 fixado (o build explica).
  - Sem ícone de 1024 px. O Whisper é compilado para o chip deste Mac.
  - **Teste intermitente em `kage-core-storage`:** `recovery_leaves_corrupted_bookmarks_and_in_flight_writes_alone` falhou 1 vez em 2026-12-30 (0 temporários limpos em vez de 1) e passou em 60 repetições sozinho e 25 da suíte. Suspeita, não confirmada: um processo filho de outro teste segura a trava recém-solta por um instante. No app, o efeito seria só deixar o temporário para a próxima limpeza.
- **Medido pelo orquestrador em 2026-12-30** (programa mínimo, assinatura ad hoc, Hardened Runtime, macOS deste Mac): sem `com.apple.security.cs.disable-library-validation`, o `dlopen` da `libonnxruntime.dylib` é **recusado** ("different Team IDs"); com o entitlement, carrega. Com o certificado local espera-se o mesmo, porque ele também não tem Team ID (a confirmar no aceite).
- **Decidido:**
  - Usar esse entitlement no app e no `kage-core`, os dois que carregam o Silero, e em mais nenhum binário. Em troca, **quando roda de dentro do bundle, o processo só carrega a ONNX Runtime do próprio bundle**: `ORT_DYLIB_PATH`, `config.toml` e `_system/` são ignorados para a biblioteca, com aviso. Sem isso, qualquer programa do usuário poderia plantar uma biblioteca e herdar a permissão do microfone. Fora do bundle, nada muda.
  - Montar o `.app` com um script do repositório, sem a CLI do Tauri (seria dependência nova). **Nenhuma dependência nova**; ligar a feature `custom-protocol` do `tauri` no build de produção é permitido e necessário (sem ela, o Tauri se considera em desenvolvimento).
  - Nome final do executável no bundle: `KageKoe`.
- **Área:** `scripts/build-macos.sh` (novo), `scripts/lib/`, `scripts/tests/`, `scripts/install-macos.sh` e `scripts/fetch-vad-assets.sh` (só o necessário), `justfile`, `apps/desktop/src-tauri/` (`Cargo.toml` só para a feature, `tauri.conf.json`, plists, `icons/`, e `src/` se a localização dos recursos exigir), `apps/desktop/README.md`; em `crates/core/kage-core-cli/`, a localização do Silero e do worker, o `doctor` e o `build.rs`; `.github/workflows/ci.yml` só para os testes dos scripts.
- **Exceções:** o `Cargo.lock` do app só muda se a feature exigir, sem crate nova.
- **Ler:** `plano-app.md` (T51 em "O que o lote 10 deixou" e "O que o lote 11 deixou"; riscos); fichas T43, T47 e T49; todos os `scripts/`; `config.rs`, `live.rs`, `locate_worker` em `transcription.rs`; `kage-core-vad/src/silero.rs`; os `build.rs` do app, da CLI, do áudio e da fala; RFC 06 §4.6; o código do `tauri` 2.13.1 e do `tauri-build` 2.8.1 sobre `custom-protocol` e `Info.plist`.
- **Critérios de aceite:**
  1. **`just build-macos`** parte de um checkout limpo e gera `apps/desktop/src-tauri/target/release/bundle/macos/KageKoe.app`: interface, app em release com `custom-protocol`, `kage-core` (`macos-live`), `kage` e `kage-worker-stt` (`whisper-metal`). Idempotente, `set -euo pipefail`; monta numa pasta temporária e só troca o resultado no fim. Falta de ferramenta (`cmake`, Swift, Node) ou de arquivo dá erro com a instrução exata.
  2. **Conteúdo:** `Contents/MacOS/{KageKoe,kage-core,kage}`, `Contents/Helpers/kage-worker-stt`, `Contents/Frameworks/libonnxruntime.dylib`, `Contents/Resources` com o modelo Silero e o ícone `.icns`, `Info.plist` completo (o nosso mais identificador, versão, executável, ícone e versão mínima do macOS). As licenças da ONNX Runtime e do Silero acompanham, se estiverem disponíveis sem download; senão, relatar.
  3. **Biblioteca e modelo:** vêm de um workspace já baixado pelo `fetch-vad-assets.sh`, com caminho configurável, e são conferidos por SHA-256 **fixado no repositório** antes de entrar no bundle (calcular dos arquivos em `~/kage-teste/_system`, já usados pelo mantenedor, e dizer isso no comentário). O build nunca baixa nada. Nenhum dos dois é versionado.
  4. **Autossuficiente:** nenhum Mach-O do bundle aponta para `target/`, Homebrew ou a pasta do usuário (`otool -L` e rpaths), e todos são arm64 com versão mínima compatível com o macOS 14.2. Um teste do script confere isso e falha se mudar.
  5. **Silero no bundle:** o app e o `kage-core` do bundle o encontram sem variável nem configuração, e a regra de "só a do bundle" vale. Testes cobrem dentro e fora do bundle, link simbólico, e uma tentativa de trocar a biblioteca por variável, `config.toml` e `_system/`. Falha ao carregar cai no VAD de energia, com aviso, sem impedir a gravação.
  6. **Worker:** o `kage-core` do bundle acha o `kage-worker-stt` em `Contents/Helpers`, inclusive chamado pelo link `/usr/local/bin/kage-core`.
  7. **Diagnóstico:** o `kage-core doctor` diz se a ONNX Runtime carrega e de onde veio, sem pedir permissão. É o que prova o entitlement depois de instalar.
  8. **Assinatura:** o `install-macos.sh` assina tudo com o perfil certo (o do `kage-core` e o do app com o entitlement novo; worker, dylib e `kage` sem ele). O entitlement de calendário sai do app, que não usa calendário. Nada mais é afrouxado. O `kage` passa a ter `Info.plist` embutido, se for simples; senão, relatar.
  9. **Prova sem o Keychain:** numa cópia temporária do bundle, assinatura **ad hoc** (`--sign -`) com os mesmos perfis e `--options runtime`; `codesign --verify --deep --strict` passa, e o `kage-core doctor` dessa cópia, com `KAGE_KOE_DATA_DIR` temporário, mostra a ONNX Runtime do bundle carregada. O mesmo sem o entitlement mostra a recusa e o VAD de energia. O worker responde ao protocolo com o motor de mentira.
  10. **Produção de verdade:** provar que o executável do app foi compilado em modo de produção e embute o `ui/dist`, sem abri-lo.
  11. **Instalação:** conferir por leitura e pelos testes com stubs que o instalador aceita este bundle, inclusive o executável `KageKoe`, a parada segura durante uma gravação e os links das CLIs.
  12. **Checagens:** a suíte completa do DoD, `just test-scripts`, `shellcheck`, `plutil -lint`, `just lint-desktop`, `just test-desktop`, `./scripts/verify-boundaries.sh`. Informar tempo de build e tamanho do bundle, por parte.
- **⚠️ Proibido:** abrir o app; rodar `install-macos.sh` ou `setup-macos-codesign.sh` de verdade; `sudo`; `security`; `codesign` com qualquer identidade que não seja `-`; escrever em `/Applications`, `/usr/local` ou `~/Meetings`; rodar `record`, `transcribe` com Apple Speech ou qualquer probe que peça permissão.
- **Fora do escopo:** notarização, DMG, atualização automática, instância única, Windows, Linux, abrir ao iniciar a sessão.
- **Revisor independente:** sim (assinatura, carga de biblioteca e mudança no core).

### Lote 12 (aprovado pelo mantenedor em 2026-12-30, começando pela T50): a interface

**Lote 12 integrado em 2026-12-30** (T50, T49) e mergeado na `main` pelo **PR #6 (`b038219`)**.

**Ordem:** T50 primeiro, depois a T49 (dependências aprovadas em 2026-12-30). Base: `miyake-san/onda2-lote12`, âncora `onda2-lote12-base`.

### T49: Janela principal · Marco 1 (app)

- **Status:** ⏳ hardware, no aceite da T51 (vista só no Chrome headless, com dados inventados) · commits `c88f9e5`, `ac58307`, `755f448` · **Lote 12** · **Depende de:** T45, T47, T50 (integradas). Revisor independente em 2 rodadas: a 1ª achou 2 importantes (sessão sem título em branco; o último salvamento recusado ao sair), corrigidos e re-revisados.
- **Área ampliada pelo orquestrador depois da revisão:** a saída do app (`src-tauri/src/last_notes.rs`, `exit.rs`, `desktop.rs`) e o comando `notes_settled`, para o app salvar as notas pendentes antes de sair.
- **Escolhas que o mantenedor pode mudar:** esconder a janela pausa o áudio; gravar pela janela abre a sessão nova, pelo atalho só oferece "Ver a gravação"; notas sob a transcrição abaixo de 1000 px; botão "Esconder tudo"; menu de contexto só em campos e texto selecionado; sem escolha de modo nem texto para o marcador; `summary.md` não é mostrado.
- **O que ainda se perde ao sair:** texto em conflito sem escolha ou recusado pelo disco (saída possível: rascunho na pasta da sessão, em `kage-core-storage`); o que não couber em 2 s com a WebView travada; no logout e no "quit" por Apple Event, só terminam os salvamentos já aceitos; encerramento forçado.
- **Pendências (nenhuma impede o uso):**
  - Nenhum teste liga o nome do evento `kage://closing` nos dois lados, nem os tipos em TypeScript ao `serde` do Rust: conferidos à mão.
  - Os READMEs não citam o "quit" por Apple Event entre os limites da saída.
  - Depois de um envio incerto, "As notas ainda não foram salvas" pode aparecer por cerca de 0,5 s sem falha real.
  - O teste do `SIGTERM` usa uma interface de mentira: não prova o evento, a WebView nem o prazo de 2 s.
- **Ver sem abrir o app:** `npm run dev --prefix apps/desktop/ui` e abrir `http://127.0.0.1:5173/dev/` (dados inventados).
- **Roteiro para juntar ao aceite da T51:**
  1. Abrir a janela pelo menu: a lista aparece, e a busca acha uma palavra dita.
  2. Abrir uma sessão com áudio, tocar e avançar: a frase atual fica destacada. Rolar a transcrição: para de acompanhar; "Acompanhar" religa.
  3. Clicar numa frase, num marcador e num resultado de busca: o áudio vai ao ponto certo.
  4. Escrever uma nota e apertar `⌘⇧H` em seguida: o áudio para e a nota está em `notes.md`.
  5. Mudar `notes.md` em outro editor e digitar na janela antes de ela reler: as duas versões aparecem. Testar as duas escolhas.
  6. Gravar pela janela com fala nos dois lados, marcar e parar: nenhuma frase se repete.
  7. Gravar por `⌘⇧R` com outra sessão aberta: a janela não troca sozinha, e a sessão nova aparece como "Sem título".
  8. Digitar uma nota e sair em menos de meio segundo, por "Sair" e por `⌘Q`, com e sem gravação: ao reabrir, a nota e o áudio estão completos.
  9. Mudar `notes.md` por fora, digitar e sair logo: o arquivo mantém a versão de fora.
  10. Sair sem nada pendente: fecha sem demora perceptível.
  11. Soltar um arquivo sobre a janela: nada abre.
  12. Usar só o teclado e depois o VoiceOver na lista, no áudio e nas notas. Trocar entre claro e escuro e reduzir a janela até o mínimo.
  13. Abrir a sessão mais longa e digitar nas notas: sem atraso.
- **Dependências aprovadas pelo mantenedor (2026-12-30), versões exatas, sem `^` nem `~`:** `react` 19.3.1, `react-dom` 19.3.1, `@tauri-apps/api` 2.13.0; de desenvolvimento, `vite` 8.4.6, `@vitejs/plugin-react` 6.4.0, `typescript` 7.1.2, `vitest` 5.1.2, `@types/react` 19.3.4, `@types/react-dom` 19.3.0. Nada além disso como dependência direta (nem `jsdom`, Tiptap, biblioteca de estilo, de ícones ou de Markdown): se faltar algo, parar e perguntar. **Nenhuma crate nova.**
- **npm:** usar `npm` com `package-lock.json` versionado. Não mexer em `.npmrc`, registro, idade mínima de publicação nem scripts de instalação, e não passar opções que afrouxem isso. Se a instalação for recusada, parar e relatar. Rodar só ferramentas já declaradas no `package.json`.
- **Decidido:** notas num campo de texto simples, sem Tiptap, para o Markdown compartilhado com o Obsidian ser preservado como foi escrito.
- **Área:** `apps/desktop/ui/**`; em `apps/desktop/src-tauri/`, `tauri.conf.json`, `capabilities/default.json` e, em `src/`, só o necessário para filtrar a navegação da WebView e ajustar os testes de configuração; `apps/desktop/README.md`; `justfile` (receitas da interface); o job macOS de `.github/workflows/ci.yml`; `.gitignore`.
- **Exceções:** nenhuma. `crates/**`, `native/**`, `scripts/**` e entitlements não mudam. Se faltar algo no contrato dos comandos, parar e relatar em vez de criar um comando novo.
- **Ler:** `plano-app.md` ("O que o lote 10 deixou" e "O que o lote 11 deixou", T49); em `src-tauri/src/`, `ipc.rs`, `error.rs`, `events.rs`, `sessions.rs`, `input.rs`, `windows.rs`, `config_tests.rs`; os tipos serializados do Core (`SessionState`, `SessionSummary`, `SessionDetail`, `SearchHit`, `Bookmark`, `CoreEvent`, `TranscriptSegment`): os tipos em TypeScript saem do `serde` real, não de suposição.
- **Critérios de aceite:**
  1. **Lista:** sessões da mais nova para a mais antiga, com título, data, duração e estado, carregadas em páginas. Estados vazio, carregando e erro têm texto próprio em pt-BR. Relê ao focar a janela, ao fim de uma gravação e em `kage://core-events-lost`, sem perder a seleção, a rolagem nem o que está sendo digitado.
  2. **Busca:** com espera curta entre teclas; uma resposta atrasada nunca substitui a mais nova. O trecho encontrado aparece destacado, tratado como texto. Escolher um resultado abre a sessão e, se o contrato trouxer o tempo, vai até ele.
  3. **Áudio e transcrição:** abre o áudio só por `audio_path`. O segmento tocando fica destacado; clicar num segmento ou marcador leva o áudio até ele. A rolagem automática para quando o usuário rola e pode ser religada. Sem áudio, ou com áudio que não abre, a transcrição continua legível. Uma transcrição de 3 h (milhares de segmentos) não trava: medir.
  4. **Notas:** salvam sozinhas pouco depois de parar de digitar, ao trocar de sessão e ao perder o foco, sempre com o SHA lido (`""` quando não havia notas). Nunca há dois salvamentos simultâneos da mesma sessão, e o texto digitado durante um salvamento não se perde. A tela diz se está salvo, salvando ou com erro.
  5. **Conflito:** se o arquivo mudou por fora, nada é sobrescrito, o salvamento automático para e o usuário escolhe entre ficar com a versão do disco ou com a sua; o texto dele fica acessível até a escolha. Um erro de rede interna ou de disco não descarta o texto. Com aviso de `notes.md`, a edição fica bloqueada e o motivo aparece.
  6. **Trocar de sessão rápido** nunca mostra nem salva as notas de uma sessão em outra. Reler o detalhe não apaga texto ainda não salvo.
  7. **Gravação:** botão de iniciar e parar conforme `SessionState`, com tempo decorrido e marcador. Ouve os eventos antes de chamar `get_session_state` e trata `not_ready`. "Livre" é `Idle`. Avisos da sessão aparecem; a sessão em curso mostra os finais ao vivo, sem duplicar os que já vieram no detalhe.
  8. **Permissões:** o que falta aparece com a instrução de usar o menu da barra; a janela não pede permissão.
  9. **Segurança:** a CSP não é afrouxada. Nada de `dangerouslySetInnerHTML`, `eval`, recurso remoto (fonte, imagem, CDN), telemetria, `localStorage` ou log com conteúdo da conversa. Título, transcrição e notas hostis aparecem como texto. A WebView só navega dentro da interface: qualquer outro endereço, janela nova ou arquivo arrastado é recusado, com teste da regra. Dados falsos e servidor de desenvolvimento não entram no build nem na configuração de produção.
  10. **Uso:** tudo por teclado, com foco visível, nomes acessíveis, contraste AA, tema claro e escuro do sistema e movimento reduzido respeitado. Janela legível de 800 px de largura para cima. Sóbria e nativa, sem enfeite. Textos curtos, em pt-BR, sem nomes internos do código.
  11. **Erros:** cada `code` do Rust tem texto próprio; um código desconhecido e um erro que chega como string têm texto genérico. Nenhum caminho absoluto na tela.
  12. **Testes** (`vitest`, ambiente Node): a lógica fica em módulos puros, com IPC e relógio injetados: ordem das respostas da busca, máquina de salvamento das notas (inclusive conflito e troca de sessão), segmento ativo, junção dos finais ao vivo, estado da gravação, textos de erro. Os componentes principais são renderizados com `react-dom/server`.
  13. **Imagens:** com dados falsos, só em desenvolvimento, capturar as telas principais (lista e detalhe, busca, conflito, vazio, gravando; claro e escuro; 800 e 1120 px) com um navegador já instalado em modo *headless* e perfil temporário. Olhar as imagens, corrigir o que estiver ruim e informar os caminhos. Sem navegador disponível, dizer isso no relatório; não instalar nada.
  14. **Checagens:** receitas `lint-ui` (tipos), `test-ui` e `build-ui` no `justfile`. O `frontendDist` passa a ser o build (`../ui/dist`), e as receitas do app e o CI geram esse build antes de compilar o Rust, com `npm ci`. Verdes: essas três, `just lint-desktop`, `just test-desktop`, `./scripts/verify-boundaries.sh`, `cargo fmt --all --check`. Informar o tamanho do build.
- **⚠️ Proibido executar o app** ou abrir janelas na tela do mantenedor.
- **Fora do escopo:** resumo por LLM, calendário, exportação, editar transcrição ou título, apagar sessão, preferências, bundle (T51).
- **Revisor independente:** sim (perda de notas e segurança da WebView).

### T50: Legenda ao vivo no HUD · Marco 1 (app)

- **Status:** ⏳ hardware, no aceite da T51 (nada visto numa tela real) · commits `384af2e`, `7f95f43` · **Lote 12** · **Depende de:** T44, T47, T48 (integradas). Revisor independente em 1 rodada: 1 importante (uma frase vencida podia ficar na tela), corrigido com um defeito vizinho achado pelo autor; as correções foram provadas por mutação e lidas pelo orquestrador, sem nova rodada do revisor.
- **Escolhas que o mantenedor pode mudar:** frases prontas somem 8 s depois da última do canal; avisos, 12 s; painel fixo de 680×160 pt no centro da parte de baixo do monitor principal; frase nova abaixo da anterior; VoiceOver não lê a legenda (para não expô-la a outros apps); fechar a janela principal não a esconde.
- **Limites:** com os dois lados falando juntos, o segundo aparece com atraso (um reconhecedor por processo). Se o `AudioAnalysisDisabled` se perder num `Lagged`, o painel segue dizendo "Ouvindo…". Avisos do Core trazem nomes internos ("transcrição (SystemAudio)"): cosmético, corrigir no Core.
- **Ver sem abrir o app:** `KAGE_HUD_PNG_DIR=<pasta> swift test --package-path native/macos-bridge` grava as imagens.
- **Roteiro para juntar ao aceite da T51:**
  1. Iniciar uma gravação: a legenda não aparece sozinha. "Mostrar legenda": aparece embaixo, no centro.
  2. Digitar num editor em tela cheia com ela visível: fica por cima, a digitação não para e os cliques passam.
  3. Falar uma frase longa: cresce em itálico, rola para cima, fica reta ao terminar e some cerca de 8 s depois.
  4. Tocar um vídeo com fala: aparece em "Reunião". Falar por cima e anotar o atraso do segundo canal.
  5. Pausar o vídeo por mais de 10 s: anotar se surge "Nenhum som da reunião"; voltar a tocar: o aviso some.
  6. `⌘⇧H` durante uma fala: some e não volta. Esperar 15 s e mostrar pelo menu: não pode piscar o texto antigo.
  7. Parar a gravação com ela aberta: o texto some. Iniciar outra: nada da anterior aparece.
  8. Compartilhar a tela no Zoom, no Meet e no Teams: some em até 2 s, "Mostrar legenda" é recusado com aviso e ela não volta sozinha.
  9. Abrir a janela e a legenda, fechar só a janela e compartilhar a tela: a legenda ainda some.
  10. Gravar sem permissão de fala: o painel diz que grava só o áudio.
- **Área:** `native/macos-bridge/Sources/KageMacStealth/`, `native/macos-bridge/include/kage_mac_stealth.h`, `native/macos-bridge/Tests/KageMacStealth*/`, `apps/desktop/src-tauri/**` e `apps/desktop/README.md`.
- **Exceções:** nenhuma. `crates/**`, `scripts/**`, entitlements, os `Cargo.lock` e o `Package.swift` não mudam; **sem dependência nova**. Se o Core não entregar algo necessário, parar e relatar.
- **Ler:** `plano-app.md` ("O que o lote 11 deixou"); fichas T47 e T48; `kage_mac_stealth.h`, `HudPanel.swift`, `StealthWindow.swift`; no app, `desktop.rs`, `windows.rs`, `stealth.rs`, `menu.rs`, `events.rs`; no core, `CoreEvent` e o `Relay` de `session_actor.rs` (quando os parciais saem e quando são apagados).
- **Critérios de aceite:**
  1. **Conteúdo:** uma faixa por canal ("Você" e "Reunião"), com o parcial mais novo; o final substitui o parcial do canal e fica visível por alguns segundos, para dar tempo de ler. `TranscriptPartial` vazio apaga só aquele canal. Parcial e final são distinguíveis sem depender só de cor. Só entra texto da sessão atual.
  2. **Aviso:** `AudioSilenceWarning`, `SessionWarning`, `AudioAnalysisDisabled` e `SessionFailed` aparecem numa linha própria, curta, sem caminhos, e não apagam a legenda. O de silêncio some quando o canal volta a ter fala. Se a sessão grava só áudio, o HUD diz isso em vez de ficar vazio.
  3. **Fim da sessão:** o texto é apagado do painel e da memória da legenda. Nada da conversa vai para log, erro, título de janela ou acessibilidade de outro app além do que o AppKit exige.
  4. **Mostrar é sempre um ato do usuário:** item do menu "Mostrar legenda"/"Esconder legenda". O HUD não aparece sozinho ao iniciar uma gravação, nem volta sozinho depois de `⌘⇧H`, de um compartilhamento ou da sessão seguinte. Sem atalho novo.
  5. **Porteiro:** o HUD passa pelas mesmas regras da janela principal (`WindowGuard`): observador ligado antes, `share_state` consultado, recusa com aviso no menu. O observador só desliga sem **nenhuma** das duas visíveis, e esconder uma não o desliga com a outra na tela. Falha ao esconder mantém a contagem e a vigilância.
  6. **Texto nunca mostra o painel:** atualizar o conteúdo com o HUD escondido não o traz de volta, inclusive numa corrida com o "esconder tudo".
  7. **Não atrapalha:** não rouba foco nem cliques, aparece sobre tela cheia, não pula de lugar nem muda de tamanho a cada palavra. Texto longo mostra o **fim** da frase, em no máximo 2 linhas por canal. Legível sobre fundo claro e escuro. Aceita acentos, emoji e escrita da direita para a esquerda; texto hostil (controle, enorme, sem espaços) não trava nem deforma.
  8. **Custo:** atualizações agrupadas (no máximo cerca de 10 por segundo), sem fila crescente na thread principal; com o HUD escondido, nenhum trabalho de desenho. Uma legenda lenta nunca atrasa a gravação nem o repasse de eventos para a interface. Depois de `Lagged`, a legenda se corrige.
  9. **C-ABI:** função nova documentada no header, com UTF-8 e tamanho explícitos; ponteiro nulo e UTF-8 inválido devolvem erro ou são tratados sem derrubar o app; o texto é copiado antes de retornar. Threads: o contrato atual do header.
  10. **Testes:** a regra da legenda (eventos + tempo → o que mostrar) é uma função pura no Rust, com relógio injetado. No Swift, o layout é testado **sem pôr janela na tela**. Um teste ou ferramenta de teste desenha a vista fora da tela em PNG, num diretório dado por variável de ambiente: gerar imagens de parcial, final, texto longo, aviso e só áudio, sobre fundo claro e escuro, e informar os caminhos.
  11. **Checagens:** `just lint-desktop`, `just test-desktop`, `swift build` sem avisos novos, `swift test` (também com a tela apagada), `./scripts/verify-boundaries.sh`, `cargo fmt --all --check`.
- **⚠️ Proibido executar o app** ou pôr janelas na tela do mantenedor.
- **Fora do escopo:** janela principal (T49), arrastar ou redimensionar o HUD, escolha de fonte ou monitor, tradução, histórico rolável, guardar a preferência entre aberturas.
- **Revisor independente:** sim (privacidade: o que pode aparecer num compartilhamento).

### Lote 11 (aprovado pelo mantenedor em 2026-12-29, começando pela T52): a casca

**Ordem:** T52 primeiro; depois T47 e T48 ([`plano-app.md`](plano-app.md)). As dependências do Tauri foram aprovadas em 2026-12-29. Base: `miyake-san/onda2-lote11`, âncora `onda2-lote11-base`.

**Lote 11 integrado em 2026-12-29** (T52, T48, T47). Checagens na branch: fmt, testes do workspace (0 falhas), clippy, clippy `macos-live`, fronteira, `swift test` (27) e, no app, 70 testes, clippy e fmt. CI verde no GitHub em 2026-12-30, Linux e macOS (a 1ª tentativa no macOS caiu por falta de runner).

### T52: Recuperação com outro processo ativo · Marco 1 (app)

- **Status:** ✅ concluída · commits `34e4f4a`, `4c172c0` · **Lote 11** · **Depende de:** nada. Revisor independente em 2 rodadas: a 1ª achou 2 importantes (teste de disputa intermitente; cancelar a finalização soltava a trava com a conversão rodando), corrigidos e re-revisados.
- **Contrato que ficou:** `SessionStore::hold_session` é chamado **antes** de `create_session` e largado depois do fim. Nunca chame `replace_transcript` com o lease da mesma sessão na mão. Cancelar `finalize_session` ou `recover_on_startup` é seguro: a sessão segue em uso até a conversão acabar, e a recuperação seguinte a fecha como `recovered`, sem agendar o resumo.
- **Pendências (nenhuma impede o uso):**
  - `ensure_flac` ainda pode apagar a última cópia do áudio com duas conversões **sem trava**, um FLAC antigo ruim e uma janela entre duas chamadas de sistema (só reproduzido com pausa artificial; a janela já existia). Correção: renomear o FLAC ruim em vez de apagar.
  - Um FLAC reprovado passa por bom, sem aviso, se o WAV for apagado por fora durante a verificação.
  - O `Drop` da trava pode tirar do registro a entrada de outro dono se o arquivo de trava for apagado à mão; comparar os ponteiros.
  - `update_summary` ainda usa transação comum e pode dar "database is locked".
  - Num volume sem suporte a trava, a gravação segue, mas a recuperação lista todas as sessões como falhas.
  - Não compilado para Windows nem Linux; não testado com o worker real do Whisper.
- **Problema:** a recuperação só reconhece uma sessão viva pelo `.part` recente. Uma sessão de outro processo sem `.part` (transcrição final, conversão para FLAC, `transcribe`) é fechada como `recovered`. Além disso, `recover_session` apaga os temporários da pasta **antes** de ler o `metadata.json`: some o `.audio.flac.tmp.*` de uma conversão em curso, ou o temporário de um `metadata.json`, `notes.md` ou `summary.md` que outro processo está gravando.
- **Área:** `crates/core/kage-core-storage/src/`; na `kage-core-cli`, `recording.rs`, `session_actor.rs`, `transcription.rs` e o `doctor` do `main.rs`, só para segurar e soltar a trava, mostrar as sessões em uso e corrigir as mensagens que mandam rodar o `doctor`.
- **Exceções:** nenhuma. Sem dependência nova (`File::try_lock` da std, como em `bookmarks.rs`), sem migração do SQLite, sem mudar o `kage-core-bus`.
- **Ler:** `session_store.rs` (`create_session`, `finalize_inner`, `recover_session`, `replace_transcript_inner`, `clean_temp_files`), `reconcile.rs`, `bookmarks.rs` (a trava que já existe), `atomic.rs`, `recording.rs`, `session_actor.rs` (`finish`, `rescue`), `transcription.rs`.
- **Critérios de aceite:**
  1. Quem grava ou transcreve segura uma trava de "sessão em uso" desde antes de a sessão ficar visível para a recuperação até a finalização terminar. O sistema a solta se o processo morrer.
  2. A recuperação não altera, não finaliza e não limpa uma sessão travada por outro, e a informa num campo novo do relatório (`#[serde(default)]`); o `doctor` a mostra. Enquanto trata uma sessão, a própria recuperação segura a trava: duas recuperações, ou uma recuperação e uma retranscrição, não se atropelam.
  3. **A trava também é solta sem o processo morrer.** O app fica aberto depois de uma falha (`AudioIncomplete`, erro ao iniciar, erro no meio do `transcribe`, ator largado) e precisa recuperar a sessão no mesmo processo, com o mesmo store. Nenhum caminho de erro pode deixá-la presa até o app fechar. Enquanto a ingestão ainda escreve no `.part`, a proteção por data recente continua valendo.
  4. Uma pasta ainda sem `metadata.json` (sessão sendo criada) e os temporários recentes de notas, resumo e metadados gravados por outro processo não são apagados. Temporários órfãos continuam sendo limpos.
  5. **A trava nunca impede nem atrasa uma gravação.** Se ela não puder ser criada, a gravação segue. A recuperação, na dúvida, não mexe na sessão e a informa.
  6. Arquivos de trava não se acumulam sem limite, ou o relatório justifica o custo. Se forem apagados, um teste prova que dois donos nunca seguram a trava ao mesmo tempo.
  7. Os workers filhos (Whisper) não herdam a trava.
  8. Testes com **dois processos de verdade**: sessão viva sem `.part`, conversão para FLAC em curso, processo morto com `SIGKILL` (recuperada logo depois) e recuperações simultâneas. Os testes atuais de recuperação continuam passando sem afrouxar o que verificam.
- **Fora do escopo:** `metadata.json` ilegível, pasta de ano ou mês ilegível, código de saída do `doctor`, edição externa com data antiga, Tauri.
- **Revisor independente:** sim (armazenamento).

### T48: `KageMacStealth`, a parte nativa do app · Marco 1 (app)

- **Status:** ⏳ hardware, junto com o app (lógica testada, nada visto numa tela real) · commit `e582e0c` · **Lote 11** · **Depende de:** nada. A T47 consome a C-ABI; a T50 preenche a legenda. Diff lido pelo orquestrador, sem revisor independente (não mexe em áudio nem armazenamento).
- **Limites da detecção de compartilhamento:** os sinais (processo `CptHost` do Zoom, barra do Chromium, moldura do Teams, `screencaptureui`) vêm de conhecimento geral, **não de compartilhamentos reais observados**; o do Teams é o mais incerto. Não reconhece Safari, Firefox, OBS, Slack, Discord, AirPlay nem o Compartilhamento de Tela do macOS. Reage em até ~1,1 s. O ajuste fica só em `ScreenShareRule.swift`.
- **CI:** o `swift test` entrou no CI e no `justfile` com a T47. Um teste exigia monitor aceso e falhava com a tela apagada (corrigido em `e260e46`).
- **Roteiro para juntar ao aceite da T51:**
  1. Com a janela principal e o HUD abertos, usar o atalho de esconder: tudo some, o ícone da barra fica, e nada volta em 30 s gravando.
  2. Com outro app em tela cheia, mostrar o HUD enquanto digita num editor: ele aparece por cima e a digitação não para.
  3. Minimizar a janela principal e usar o atalho: a miniatura some do Dock.
  4. Com o HUD visível, compartilhar a tela inteira no Zoom, no Teams e no Meet pelo Chrome, um de cada vez: o HUD some em até 2 s. Anotar qual falhou.
  5. Em chamada no Zoom e no Teams, **sem** compartilhar: o HUD continua visível.
  6. Abrir o Cmd+Shift+5 e cancelar: o HUD some; anotar quanto demora para o estado voltar.
- **Área:** `native/macos-bridge/Sources/KageMacStealth/`, `native/macos-bridge/include/kage_mac_stealth.h` (novo) e `native/macos-bridge/Package.swift` (só o alvo `KageMacStealth` e, se couber, um alvo de teste dele).
- **Exceções:** nenhuma. `KageMacFFI`, `KageMacAudio` e `KageMacSpeech` não mudam; sem dependência externa.
- **Decidido:** HUD como `NSPanel` nativo em Swift (2026-12-28). O ícone da barra de menus fica todo no Rust/Tauri (auditoria §3.1): sem `NSStatusItem` aqui.
- **Ler:** RFC 01 §3.4.1 e §4 (`KageMacStealth.h`); os achados sobre `NSPanel`, tray e `ScreenShareWatcher` em `validation-and-improvements.md` §3.1; como `KageMacAudio` expõe a C-ABI (`@_cdecl`, callbacks com contexto, códigos de erro).
- **Critérios de aceite:**
  1. **C-ABI com header próprio**, documentada: proteger uma janela dada pelo Tauri (`sharingType = .none` e comportamento de coleção); esconder tudo; criar, mostrar, esconder e destruir o HUD; ligar e desligar o observador de compartilhamento; consultar o estado atual dele. Códigos de erro claros; ponteiro nulo não derruba o app.
  2. **Threads:** cada função pode ser chamada de qualquer thread e faz o trabalho de AppKit na principal, sem deadlock quando já está nela. "Esconder tudo" chamado da principal já voltou com as janelas escondidas.
  3. **Esconder tudo** cobre todas as janelas do app, inclusive o HUD e janelas auxiliares, e nenhuma volta sozinha (nem por uma atualização do HUD). Não derruba o ícone da barra de menus.
  4. **HUD:** `NSPanel` com `.nonactivatingPanel`, que nunca vira janela principal nem de teclado, não ativa o app, aparece sobre telas cheias e em todos os espaços, com `sharingType = .none`. Nasce escondido. O conteúdo é uma área vazia que a T50 preenche.
  5. **Observador de compartilhamento:** só metadados públicos (`CGWindowListCopyWindowInfo` sem ler `kCGWindowName`; processos ativos), sem pedir permissão de Gravação de Tela. Avisa por callback só na mudança de estado; quem decide esconder é o Rust. Intervalo e custo de CPU no relatório. Depois de desligar, nenhum callback chega, e o contexto pode ser liberado.
  6. A regra de detecção é uma função pura sobre a lista de janelas e processos, testada com casos de exemplo (Zoom, Teams, Chrome, captura do sistema, nenhum), incluindo falsos positivos óbvios: ter o Zoom aberto não é compartilhar.
  7. `swift build --package-path native/macos-bridge` sem avisos novos, e `./scripts/verify-boundaries.sh` verde. Testes sem abrir janela na tela do mantenedor nem pedir permissão.
  8. O relatório traz um roteiro curto de hardware para juntar ao aceite da T51 e diz o que só o app real prova.
- **Fora do escopo:** `apps/desktop`, `build.rs`, atalhos, tray, texto da legenda (T50), Windows e Linux.

### T47: Casca Tauri do app · Marco 1 (app)

- **Status:** ⏳ hardware, no aceite da T51 (o app **nunca foi aberto**; a ligação com o Tauri só compila e passa no clippy) · commits `823c65b`, `e7bd8b5`, `e260e46` · **Lote 11** · **Depende de:** T44, T45, T46, T48, T52 (todas integradas). Revisor independente em 2 rodadas: a 1ª achou 2 importantes (reabrir em menos de 30 s após uma queda deixava a sessão presa em `recording`; `SIGTERM` do instalador cortava a gravação), corrigidos e re-revisados. O `e260e46` fecha um menor da 2ª e foi conferido só pelo orquestrador.
- **Contrato para a T49:** em [`plano-app.md`](plano-app.md) ("O que o lote 11 deixou").
- **Decisões tomadas:** sem permissão de fala, grava só o áudio, com aviso (o pedido sai pelo menu); menu padrão do Tauri trocado, porque o "Quit" dele pula a saída segura; atalhos no texto do menu, não como aceleradores; evento extra `kage://core-events-lost`; `NSCalendarsFullAccessUsageDescription` fora do `Info.plist` até haver calendário; feature `protocol-asset` do `tauri`, exigida pelo `assetProtocol`.
- **Pendências (nenhuma impede o uso):**
  - **Decisão do mantenedor:** `⌘⇧R` enquanto a gravação anterior é salva só avisa no menu; a alternativa é guardar o pedido e iniciar quando ficar livre.
  - Logout, desligar e "quit" por Apple Event: o Tauri 2.13 não deixa segurar a saída; o app espera bloqueando a thread principal, e o macOS pode matá-lo antes. "Forçar encerrar" não espera. A gravação é recuperada ao abrir.
  - Suspeita: `SIGTERM` com o menu aberto pode adiar o fim do processo até o menu fechar (a gravação já estaria fechada).
  - Suspeita: o macOS pode aceitar um atalho já usado por outro app, sem erro; aí o aviso não aparece.
  - Sem teste que pegue: ligar o tratador de `SIGTERM` no `main.rs`, pedir recuperação após `SessionFailed`, esconder ao compartilhar e avisar do atalho ignorado (mutações passaram). Vão no roteiro abaixo.
  - Um erro da própria recuperação só avisa, sem nova tentativa. Sem instância única: duas cópias abertas disputam atalhos.
- **Roteiro para juntar ao aceite da T51** (app assinado):
  1. Abrir: só o ícone na barra, nada no Dock nem no Cmd+Tab. O menu mostra "Pronto".
  2. Escolher "Permitir reconhecimento de fala…" e aceitar; o item some.
  3. `⌘⇧R`: aceitar microfone e áudio do sistema. O ícone não muda; o menu, mesmo aberto, passa a mostrar "Gravando desde…".
  4. `⌘⇧M` e depois `⌘⇧R`: conferir áudio, transcrição e marcador na pasta da sessão.
  5. `⌘⇧R` duas vezes bem rápido: nenhuma gravação sobra. Apertar enquanto uma gravação longa é salva: o aviso aparece no menu e some na próxima gravação.
  6. Abrir a janela e apertar `⌘⇧H` gravando: ela some e a gravação segue. Uma captura de tela com a janela aberta não a mostra.
  7. Compartilhar a tela no Zoom, no Meet e no Teams: a janela some, não abre pelo menu e não volta sozinha.
  8. Gravando, "Sair"; em outra gravação, `⌘Q`: o app espera e a sessão fica concluída.
  9. Gravando, rodar o instalador, uma vez com o menu aberto: o app fecha a gravação e sai. Acima de 10 s, o instalador desiste sem trocar nada.
  10. Gravando, forçar o encerramento e reabrir em menos de 30 s: em cerca de 35 s a sessão aparece recuperada, sem reabrir.
  11. Gravando, encerrar a sessão do macOS: anotar se ele esperou; reabrir e conferir.
  12. Ocupar `⌘⇧M` com outro app, abrir o KageKoe e anotar se o aviso aparece.
- **Dependências aprovadas pelo mantenedor (2026-12-29), versões exatas:** `tauri = "=2.13.1"` (feature `tray-icon`), `tauri-build = "=2.8.1"`, `tauri-plugin-global-shortcut = "=2.4.1"`. As crates que o workspace já usa podem entrar no app na mesma versão do `Cargo.lock` da raiz. Qualquer outra dependência nova: parar e perguntar.
- **Área:** `apps/desktop/src-tauri/**` (com um `Cargo.lock` próprio, versionado), `apps/desktop/ui/` (só uma página estática provisória, sem npm), `apps/desktop/README.md`, `justfile` (só receitas de checagem) e o job macOS de `.github/workflows/ci.yml`.
- **Exceções:** nenhuma. `crates/**`, `native/**`, `scripts/**`, `entitlements*.plist` e o `Cargo.toml` da raiz não mudam: o app **continua fora do workspace**, para o CI do Linux não exigir WebKitGTK. Se faltar algo no core, parar e relatar.
- **Ler:** `plano-app.md` ("O que o lote 10 deixou para os próximos", T47); a documentação no topo de `session_actor.rs`; `live_session.rs`, `config.rs`, `logging.rs`; `SessionStore` e `reconcile.rs`; `kage_mac_stealth.h`; o `build.rs` de `kage-core-audio` (como compila e liga a ponte); RFC 01 §3.4.1; RFC 07 §2.4; RFC 06 §4.4, §4.5 e §4.7 com as correções de `validation-and-improvements.md` §3.1 e §3.6, que prevalecem sobre as RFCs.
- **Critérios de aceite:**
  1. **Abrir:** `Accessory`, sem janela visível, só o ícone na barra de menus. Abre o store, roda `recover_on_startup`, depois inicia o ator com `mac_session_planner`. Guarda o `CommandBus` e o `SessionHandle` até sair. Falha ao abrir o store ou na recuperação não fecha o app em silêncio: aparece no menu e no log. Uma recuperação demorada não congela a barra de menus.
  2. **Gravar:** `Cmd+Shift+R` e o item do menu iniciam ou param conforme `SessionState`. Apertar várias vezes seguidas não abre duas sessões nem perde o pedido de parar. "Livre" é `Idle`, não `SessionCompleted`.
  3. **Esconder:** `Cmd+Shift+H` chama `kage_stealth_hide_all` direto, sem depender do ator, do store ou da interface, e a gravação continua. Nada reaparece sozinho.
  4. **Marcar:** `Cmd+Shift+M` grava um marcador no instante atual da sessão; sem sessão, não faz nada.
  5. Um atalho já ocupado por outro app não impede abrir nem os demais atalhos: vira aviso no menu.
  6. **Discrição:** o ícone é monocromático e **igual** gravando ou não; o estado só aparece dentro do menu. Nenhuma notificação do sistema.
  7. **Janela:** protegida com `kage_stealth_protect_window`; fechar só esconde. Ao mostrar: observador ligado antes, `share_state` consultado, e não mostra se houver compartilhamento provável. O callback esconde tudo. Observador desligado sem janelas visíveis. O HUD é criado escondido; a T50 o preenche e decide quando mostrá-lo.
  8. **Sair** (menu, `Cmd+Q`, fim de sessão do macOS que o Tauri entregar): segura a saída, espera `shutdown()` com prazo acima de 40 s sem travar a thread principal, e só então encerra. Pedir de novo não corta a espera. O relatório diz quais caminhos de saída (logout, `SIGTERM`) não passam por aí.
  9. **Permissões:** `get_runtime_permissions_status` só **consulta** microfone e fala, sem abrir pedido; o áudio do sistema aparece como "não consultável" se não houver API pública. O pedido de fala acontece por ação explícita do usuário, fora do início da gravação. O menu avisa o que falta.
  10. **Comandos:** `start_recording`, `stop_recording`, `add_session_bookmark`, `list_sessions`, `get_session_detail`, `search_sessions`, `save_manual_notes`, `panic_hide`, `get_session_state` e o de permissões. Erros tipados e serializáveis, sem caminho absoluto nem conteúdo no log. `save_manual_notes` exige o `expected_sha256` (vazio = "não havia notas"): a interface não consegue sobrescrever sem conferir. Limites de tamanho e quantidade nas entradas.
  11. **Eventos:** `kage://core-event` repassa os `CoreEvent`; um assinante atrasado (`Lagged`) avisa a interface para reler, sem derrubar o repasse. `kage://session-state` leva o `SessionState`.
  12. **Segurança:** CSP com `media-src` e `connect-src` só para o IPC (sem `127.0.0.1:*`, que nada usa ainda), `object-src 'none'`, `base-uri 'self'`. `assetProtocol` limitado aos áudios das sessões: o escopo é o caminho que o store devolveu, liberado em tempo de execução, nunca `**` nem a pasta pessoal. Capabilities sem permissões de atalho nem de proteção de conteúdo para a WebView, e só os comandos usados. `Info.plist` com `NSSupportsAutomaticTermination` e `NSSupportsSuddenTermination` em `false`; sem chaves de permissão que o app não usa.
  13. **Testes** da lógica (decisão dos atalhos, saída com prazo, porteiro da janela, conversão de erros e eventos, validação das entradas) sem abrir janela, com store temporário e o backend mock. Nada grava em `~/Meetings`.
  14. **Checagens:** com `--manifest-path apps/desktop/src-tauri/Cargo.toml`: `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings` e `cargo fmt --check`, todas com `--locked` onde couber; mais a suíte do workspace. O `justfile` ganha as receitas do app e o `swift test`; o job macOS do CI ganha `swift test` e o clippy e os testes do app. O relatório traz o tamanho do que o CI passa a compilar.
- **⚠️ Proibido executar o app** (`cargo run`, `cargo tauri`, abrir o binário): ele pede permissões, registra atalhos globais e abre `~/Meetings`. Quem abre é o mantenedor.
- **Fora do escopo:** interface em React (T49), texto da legenda (T50), bundle, assinatura e `externalBin` (T51), modelos, calendário, resumo, instância única, Windows e Linux.
- **Revisor independente:** sim (ciclo de vida da gravação e segurança da ponte IPC).

### Lote 10 (aprovado pelo mantenedor em 2026-12-28): base do app

Primeiro lote do [`plano-app.md`](plano-app.md). **Dois sublotes:** 10a = T43, T45 e T46 em paralelo; 10b = T44, que usa o marcador da T45 e a configuração da T46. O plano previa as quatro juntas; a T44 teria de inventar os dois contratos.

**Áreas disjuntas no 10a:** scripts e plists (T43), `kage-core-storage` (T45), `kage-core-cli` (T46). **Integração:** T45, T46, T43 e depois a T44. **Revisor independente:** T45 (armazenamento), T44 (ciclo de vida da gravação) e T43 (mexe em chaves e em `/Applications`).

**Dependência nova:** `toml = "=0.8.23"` na `kage-core-cli` (T46), já presente no `Cargo.lock` como transitiva.

**Lote 10 integrado em 2026-12-29** (âncora `onda2-lote10-base` = `b4d40fc`). Checagens verdes na árvore final: fmt, testes do workspace (0 falhas), clippy, clippy `macos-live`, testes do binário `kage-core` com `macos-live`, fronteira e `just test-scripts` (123). A ponte Swift não mudou. Revisores independentes: T43, T45 e storage em 1 rodada, T44 em 2; nenhum bloqueante, e o que foi devolvido foi corrigido.

**Correção extra no armazenamento** (`bf3e426`, `afc506d`), saída da revisão da T45: a recuperação leva ao índice o que só chegou ao disco, sem apagar frases que só existem no índice; uma sessão com erro não impede as outras (`RecoveryReport::failed_sessions`); salvar notas ou resumo não recria uma pasta apagada. A correção final (`afc506d`) foi conferida pelo orquestrador, sem nova rodada do revisor.

**Pendências do lote 10:**
- **Recuperação com outro processo ativo: T52** (lote 11), antes de o app chamar `recover_on_startup`.
- **Recuperação:** `metadata.json` ilegível é ignorado em silêncio; uma pasta de ano ou mês ilegível ainda derruba a recuperação inteira; o `doctor` sai com 0 mesmo listando falhas. Uma edição externa com o mesmo tamanho e data antiga não chega à busca (o detalhe lê o disco).
- **Notas, resumo e marcadores** são recusados se a pasta do ano ou do mês for um link para outro disco (limite aceito). Resta uma janela curta entre conferir o SHA e gravar as notas.
- **Ator:** iniciar e parar o Core Audio não têm prazo; uma ingestão que termina sem erro antes do `stop` não é tratada como falha; `live_session.rs` e o caminho de falha do `record` não rodaram em hardware.
- **Textos da CLI:** `record.rs` (2º Ctrl+C) e `transcription.rs` mandam rodar o `doctor` sem avisar para esperar outra gravação terminar.
- **Configuração:** um `OnceLock` no `main.rs` guarda o VAD do Whisper; o `language_hint` da sessão vence o `config.toml` nos dois canais.
- **Teste intermitente do lote 9:** há uma causa provável, mas ninguém reproduziu a falha.

### T43: Assinatura e instalação · Marco 1 (app)

- **Status:** ⏳ execução do mantenedor (roteiro em [`como-testar.md` §2w](como-testar.md)) · commits `805002e`, `5febf05` · **Lote 10a** · **Depende de:** nada.
- **Área:** `scripts/setup-macos-codesign.sh`, `scripts/install-macos.sh`, `scripts/lib/` (novo), `scripts/tests/` (novo), `justfile` (só as receitas de assinatura, instalação e teste dos scripts), `apps/desktop/src-tauri/entitlements.plist` e `entitlements-cli.plist` (novo).
- **Exceções:** nenhuma.
- **Ler:** RFC 06 §3.3, §3.4, §4.2 e §4.6; os achados P0 #3, #4 e #5 em `validation-and-improvements.md` §3.6. O código da RFC tem esses defeitos: não o copie sem corrigir.
- **⚠️ Proibido executar:** `setup-macos-codesign.sh`, `install-macos.sh`, `sudo`, `security` e `codesign`, nem com stubs no `PATH`. A lógica de decisão vai para funções em `scripts/lib/`, testadas com textos de exemplo. Quem executa os scripts é o mantenedor.
- **Critérios de aceite:**
  1. **Certificado:** conta as identidades com o nome **com e sem** a confiança aplicada. Uma confiável: termina sem mudar nada. Uma sem confiança: só aplica a confiança, sem gerar outra. Duas ou mais: para com instruções de limpeza.
  2. Falha do `set-key-partition-list` ou da confiança aparece e termina com erro. Nenhuma senha vai para arquivo ou log. Arquivos temporários com `umask 077`, apagados na saída. Funciona com o OpenSSL do Homebrew e com o `/usr/bin/openssl` (a opção `-legacy` só existe em um deles).
  3. **Assinatura de dentro para fora**, sem `--deep`: do item mais profundo para o bundle, com `--options runtime --timestamp=none` e o entitlement certo por tipo. Verificação estrita antes de tocar em `/Applications`.
  4. **Troca segura:** o app atual vira um backup com nome próprio; o novo é verificado no lugar; se algo falhar, o anterior volta. O backup só é apagado no fim. Em nenhum momento um `rm -rf` recebe variável vazia ou caminho fora de `/Applications/KageKoe.app*`.
  5. Encerra `KageKoe`, `kage-core`, `kage` e `kage-worker-stt` **do usuário atual** com `TERM`, espera até 10 s (uma gravação precisa fechar) e, se algum continuar, **para com aviso em vez de usar `KILL`**: matar uma gravação deixaria a sessão por recuperar.
  6. CLIs com identificador próprio e o mesmo certificado, como hoje. Links em `/usr/local/bin` só para os binários que estão no bundle, e nunca sobre um arquivo que não seja link nosso. Sem LaunchAgent (depende do scheduler).
  7. `bash -n` e `shellcheck` limpos; `plutil -lint` nos plists; testes das funções puras com um comando único (`just test-scripts`). Idempotente e com `set -euo pipefail`.
  8. O relatório traz o roteiro de execução do mantenedor e diz o que não pôde ser testado.
- **Fora do escopo:** montar o bundle (`just build-macos`, T51), `disable-library-validation` (decidir na T51), Tauri.

### T44: Ator de sessão · Marco 1 (app)

- **Status:** ⏳ hardware, junto com o app (lógica provada com áudio simulado) · commits `7098781`, `c181900`, `7a5bbe3` · **Lote 10b** · **Depende de:** T45, T46.
- **Área:** `crates/core/kage-core-cli/src/session_actor.rs` (novo), `src/live_session.rs` (novo, `macos-live`), `src/record.rs` (só para usar a montagem que subir para a lib) e `src/lib.rs`.
- **Exceções:** `kage-core-bus` só com adições, se faltar um evento para parciais ou falhas; justificar no relatório.
- **Ler:** `recording.rs` inteiro, `record.rs`, `kage-core-bus/src/lib.rs`, RFC 07 §2.4, `config.rs` (T46), `SessionStore::add_bookmark` (T45).
- **Critérios de aceite:**
  1. O ator consome o `Receiver<CoreCommand>` e trata `StartSession`, `StopSession` e `AddBookmark`. Quem chama recebe o resultado (`SessionId` ou erro), não só o envio.
  2. Uma sessão por vez: um segundo `StartSession` devolve erro claro e não toca a que grava. `StopSession` ou `AddBookmark` com outro id devolve erro.
  3. Finais, parciais, avisos e fim chegam a quem assina, sem que um assinante lento atrase a gravação.
  4. **Nunca perde gravação:** fechar o canal de comandos, pedir o encerramento ou largar o ator finaliza a sessão. Erro ao iniciar deixa o ator pronto para outra. Falha da transcrição grava só o áudio, com aviso.
  5. Parar não bloqueia o ator para consultas de estado (`idle`, `starting`, `recording`, `stopping`).
  6. O backend e a transcrição entram por injeção. A montagem real do macOS sai do `record.rs` para a lib, e o `record` passa a usá-la sem mudar o comportamento.
  7. Testes com o backend mock: ciclo completo, início duplo, parar duas vezes, falha ao iniciar, canal fechado durante a gravação, marcador.
- **Fora do escopo:** Tauri, atalhos, `EnrichActiveSession`, criptografia de sessão, parada automática por silêncio (campos não suportados devolvem erro ou aviso, nunca são ignorados em silêncio).

### T45: Detalhe da sessão e marcadores · Marco 1 (app)

- **Status:** ✅ concluída · commits `e3ff19a`, `9ffdcde` e a correção da recuperação `bf3e426`, `afc506d` · **Lote 10a** · **Depende de:** nada.
- **Área:** `crates/core/kage-core-storage/src/` (`session_store.rs`, `lib.rs` e módulos novos).
- **Exceções:** nenhuma. O `kage-core-bus` não muda.
- **Ler:** `SessionStore`, `save_manual_notes`, `replace_transcript`, `recover_on_startup`, `atomic.rs`; RFC 04 §3.1.2; RFC 07 §2.4 (`get_session_detail`, `add_session_bookmark`).
- **Critérios de aceite:**
  1. `SessionStore::get_session_detail(session_id)` devolve metadados, segmentos, notas com o SHA-256 que o `save_manual_notes` aceita em `expected_sha256`, resumo, marcadores, pasta e caminho do áudio. Tipos serializáveis.
  2. O disco é a fonte da verdade. Durante a gravação, ou sem `transcript.json`, os segmentos vêm do índice. Arquivo ausente vira `None` ou lista vazia; **arquivo corrompido não derruba o detalhe**: o resto volta, com um aviso.
  3. O caminho do áudio é sempre um arquivo real dentro da pasta da sessão. `metadata.json` hostil (`../`, caminho absoluto, link simbólico para fora) dá `None`, com teste.
  4. `SessionStore::add_bookmark(session_id, timestamp_ms, label)` grava `bookmarks.json` (versão de esquema, escrita atômica, ordem de tempo) e devolve o marcador. Funciona durante a gravação e depois. Chamadas simultâneas não perdem marcador. Um `bookmarks.json` corrompido devolve erro e **não é sobrescrito**.
  5. `finalize_session`, `replace_transcript` e `recover_on_startup` preservam os marcadores, com teste.
  6. **Teste intermitente:** investigar a falha do `old_transcript_json_without_language_is_reindexed_with_null_language` no `SqliteSessionStore::open` (vista uma vez, com a suíte completa em paralelo). Corrigir só se a causa for demonstrada; senão, relatar o que foi descartado.
- **Fora do escopo:** apagar ou editar marcadores, indexá-los na busca, migração do SQLite (se parecer necessária, pare e pergunte), comando de CLI.

### T46: Configuração por arquivo · Marco 1 (app)

- **Status:** ✅ concluída (Silero real só no aceite do app) · commit `b7ffc97` · **Lote 10a** · **Depende de:** nada.
- **Área:** `crates/core/kage-core-cli/`: `src/config.rs` (novo), `src/lib.rs`, `src/live.rs`, `src/transcribe.rs`, `src/record.rs`, `src/main.rs`, `examples/`, `Cargo.toml`; `config/kage-koe.example.toml`; `Cargo.lock` só pelo cargo.
- **Exceções:** nenhuma. `paths.rs` do storage não muda.
- **Dependência aprovada:** `toml = "=0.8.23"`. Nenhuma outra.
- **Ler:** `AppRuntimeDirs::config_file`, `live::make_vad`, `transcribe::make_vads`, `RecordArgs`, `config/kage-koe.example.toml`, RFC 07 §1 ("Configuração TOML Única"), ADR-0008, `scripts/fetch-vad-assets.sh`, catálogo de modelos (`kage-core-stt/src/models/`).
- **Critérios de aceite:**
  1. `kage_core_cli::config` lê o `config.toml` e devolve valores prontos mais uma lista de avisos. **Nunca impede gravar:** arquivo ausente usa os padrões sem aviso; arquivo ilegível, TOML inválido, tipo errado ou arquivo acima de 1 MiB usa os padrões com aviso. Um campo inválido não descarta os outros. Seções e chaves desconhecidas são aceitas, porque outros módulos usam o mesmo arquivo.
  2. Precedência: opção da linha de comando, variável de ambiente, `config.toml`, padrão. Testada campo a campo, sem alterar o ambiente do processo nos testes.
  3. Campos: `[recording]` com `language`, `language_remote`, `mic_device` e `bleed_gate`; `[vad]` com `silero_model` e `onnxruntime_dylib`. Sem `recording.language`, vale `[calendars].default_language_hint` (ADR-0008) e depois `pt-BR`. `~/` é expandido; caminho relativo é recusado com aviso.
  4. Sem caminhos configurados, o Silero é procurado nos lugares onde o `fetch-vad-assets.sh` e o `models download` o deixam no workspace atual. Se faltar o modelo ou a biblioteca, usa o VAD de energia. Assim, um app aberto pelo Finder acha o Silero sem variáveis.
  5. `make_vad` e `make_vads` recebem os caminhos por parâmetro; `record`, `transcribe` e os exemplos usam a configuração. Sem `config.toml` e com as variáveis de hoje, o comportamento não muda.
  6. `kage-core status` diz se o arquivo foi lido, os valores em uso e os avisos (texto e `--json`).
  7. O `config/kage-koe.example.toml` é lido por um teste, sem avisos.
  8. Um valor do arquivo só aparece em aviso se for de um campo conhecido, e nunca o conteúdo bruto: o arquivo é editado à mão e pode ter um segredo no lugar errado.
- **Fora do escopo:** gravar o arquivo, `storage.workspace_dir`, atalhos e `[stealth]` (T47), roteador e LLM.

### Lote 9 (aprovado pelo mantenedor em 2026-12-24): dispositivo padrão e achados do hardware

**Hardware de 2026-12-24** (`record --duration 60`, MacBook Pro + WH-1000XM5):

| Sessão | O que aconteceu |
|---|---|
| `479bb2df` (VAD de energia) | Mic gravado sem interrupção por 60,9 s, 0 frames descartados, mas quase nada reconhecido depois de 16 s. O mic ficou perto de −28 dB sem pausas; numa simulação do `EnergyVad` sobre o arquivo, o limiar subiu de −74 para cerca de −22 dB e as janelas com fala caíram de 100% para 0–10% (**T41**). O canal do sistema virou zero exato aos 3,118 s, porque o mantenedor parou o vídeo; nada avisou (**T42**). |
| `5ebdc446` (Silero v5) | Falas detectadas até 47 s (10 falas, 6 com texto). O mantenedor trocou a **entrada** para o headset durante a gravação e o `record` continuou no mic do MacBook (**T40**). Nenhum áudio do sistema tocando. |

**Terceira sessão, `5680cb95` (Silero v5): §4.0 validado e Marco 0 fechado.** Saída trocada alto-falante ↔ WH-1000XM5 nos dois sentidos com vídeo tocando: 60,0 s, 0 frames descartados, 6 falas do sistema transcritas ao longo das trocas, maior silêncio com o vídeo tocando de 217 ms.

**T41 confirmada por retranscrição:** o áudio da `479bb2df` com Silero e `whisper-tiny` deu 14 segmentos, com fala real do mantenedor até 58 s; o `record` com VAD de energia tinha gravado 4 (o último aos 24 s).

**Decisão do mantenedor (2026-12-24):** capturar a entrada e a saída do dispositivo padrão do sistema; com o headset ativo, é ele. Substitui, como comportamento padrão, a política da RFC 01 §3.1.2 (evitar mic Bluetooth para preservar o A2DP). Custo conhecido: abrir o mic do fone o põe em HFP (som mono, qualidade de chamada).

**Áreas disjuntas:** T40 na ponte Swift e na seleção de mic; T41 em `kage-core-vad`; T42 em `watchdog.rs` e `ingest.rs`. **Ordem de integração:** T41, T42, T40. Revisor independente na T40 e na T42 (core de áudio).

**Lote 9 integrado em 2026-12-24** (âncora `onda2-lote9-base` = `df6cf36`). Checagens verdes na árvore final: fmt, 732 testes (0 falhas), clippy, clippy `macos-live`, fronteira e `swift build`. Roteiro: [`como-testar.md` §2v](como-testar.md).

- **T41 no áudio real:** a cópia da `479bb2df`, com VAD de energia e `whisper-tiny`, ficou coberta de 0,5 s a 60,9 s. O VAD não achou pausas ali e cortou a cada 10 s; o Silero separa melhor as falas.
- **T40:** revisor em 2 rodadas. A 1ª achou 2 importantes (reinício sem fim com fone instável; todos os mics rejeitados), corrigidos e re-revisados.

**Hardware de 2026-12-28** (§2v, WH-1000XM5, as três com **Silero v5**; níveis conferidos nos arquivos):

| Sessão | Resultado |
|---|---|
| A, `t40-headset` (60,0 s) | Mic do fone gravado e transcrito do início ao fim; sistema zerado de 41,5 s a 55,6 s com **um** aviso, e a captura voltou com o vídeo. 0 frames descartados. |
| B, `t40-trocas` (100,0 s) | Começou no fone, foi para o MacBook aos ~27 s e voltou aos ~58 s, entrada e saída juntas (ordem diferente da do roteiro). Lacunas do mic nas trocas: 0,3 s e 0,8 s. 0 frames descartados, 18 de 21 falas reconhecidas, 2 descartadas pelo bleed gate. O sistema ficou zerado por 5,6 s na ida para o MacBook; o arquivo não diz se o vídeo pausou sozinho. |
| C, `t40-fone-desligado` (60,0 s) | Ao desligar o fone, o mic passou para o MacBook com ~0,2 s de lacuna e a fala seguiu transcrita até o fim. O sistema zerou aos 14,1 s, antes da troca, e não voltou a tocar. |

**T40 e T42 (sistema) validadas.** Não exercitados: a **T41** ao vivo (as variáveis do Silero estavam ativas; ela segue provada só na cópia da `479bb2df`) e o aviso de zeros no **mic** da T42 (só testes automáticos).

**Pendências do lote 9** (nenhuma impede o uso):
- Até ~500 ms de áudio com a taxa antiga quando a taxa do mic muda: a trilha pode atrasar até ~1 s ou adiantar até ~0,33 s. Igual à base. Se o hardware mostrar, usar um listener de `kAudioDevicePropertyNominalSampleRate`.
- `AudioDeviceSwitched` pode levar a taxa anterior do mic; importa quando o app mostrar esse campo.
- Em `auto`/UID, um mic que oscila reinicia a cada ~3 s, sem teto (a base reiniciava a cada 0,5 s).
- Entre dois mics rejeitados, um fone que muda de taxa a cada abertura pode não se recuperar.
- As decisões do mic em Swift são funções puras, mas o `Package.swift` não tem alvo de teste.
- Falta um teste da T42 com troca de taxa durante os zeros e com estéreo.
- O comentário de `unsafe` em `kage-core-audio/src/macos.rs` ainda cita o `AVAudioEngine`; o rótulo "alertas TCC" do `record_probe` agora inclui avisos que não são de TCC.
- **Teste intermitente:** `session_store::tests::old_transcript_json_without_language_is_reindexed_with_null_language` falhou uma vez no `SqliteSessionStore::open` (worktree da T40) e não se repetiu. Causa em aberto.

### T40: Microfone segue a entrada padrão do macOS · Marco 0 (captura)

- **Status:** ✅ concluída, validada em hardware 2026-12-28 · commits `a48a83b`, `93d1728` · **Lote 9** · **Depende de:** nada.
- **Área:** `native/macos-bridge/Sources/KageMacAudio/ProcessTapCapture.swift` e `InputDevices.swift`; `crates/core/kage-core-audio/src/lib.rs` (`MicDeviceSelection` e o padrão do `CaptureConfig`); `crates/core/kage-core-cli/src/main.rs` (só a flag `--mic` e a ajuda) e `src/record.rs` (só a exibição da troca).
- **Exceções:** comentários de `kage_ffi.h`, `examples/live_probe.rs` e `record_probe.rs`, se o padrão deles mudar. A ABI não muda.
- **Ler:** a decisão acima; RFC 01 §3.1.2; `resolveMicDevice`, `autoMicChoice`, `restartMic`, `checkStreams` e `installOutputListener`.
- **Critérios de aceite:**
  1. O padrão do `record` e do `CaptureConfig` passa a ser o dispositivo de entrada padrão do sistema, inclusive Bluetooth. `--mic auto` (evita Bluetooth e virtuais) e `--mic <UID>` continuam existindo.
  2. Em `default`, um listener de `kAudioHardwarePropertyDefaultInputDevice` reabre o mic no novo dispositivo durante a sessão. Trocas repetidas para o mesmo dispositivo não o reabrem. Em `auto` e UID, a troca não tem efeito.
  3. Se o novo dispositivo falhar ao abrir, volta ao anterior ou ao embutido, com aviso. A gravação nunca para, e o fone desligado no meio da sessão cai no novo padrão do sistema.
  4. A reconfiguração do fone para HFP (~2–3 s) não provoca laço de reinícios pelo watchdog. A troca de taxa (por exemplo, 48 kHz para 16 ou 24 kHz) mantém a linha do tempo da T31; a lacuna vira silêncio.
  5. A CLI mostra cada troca com o nome do dispositivo e distingue entrada de saída (`🎙 mic` e `🔁 saída do sistema`).
  6. A saída continua vindo do tap global, qualquer que seja o dispositivo de saída. A lógica de decisão fica em função pura; o que não tiver alvo de teste Swift é declarado no relatório.
  7. `swift build` verde e roteiro de hardware: começar com o headset como padrão; trocar entrada e saída no meio, nos dois sentidos, com vídeo tocando; desligar o fone gravando.
- **Fora do escopo:** gravar dois microfones ao mesmo tempo; a identidade TCC.

### T41: VAD de energia com som contínuo · Marco 1 (qualidade da transcrição)

- **Status:** ✅ concluída (provada em áudio real gravado; não exercitada ao vivo) · commit `6e5b725` · **Lote 9** · **Depende de:** nada.
- **Área:** `crates/core/kage-core-vad/src/lib.rs` (`EnergyVad` e testes).
- **Exceções:** nenhuma.
- **Ler:** `EnergyVad::process_frame`, `SpeechSegmenter`; a sessão `479bb2df` na tabela acima.
- **Critérios de aceite:**
  1. Teste sintético com 60 s de fala simulada perto de −28 dB, com variação de nível e sem pausas abaixo de −43 dB: a detecção não cai depois dos primeiros segundos. O teste falha no código atual.
  2. Ruído estacionário (ventilador) a −45 dB ainda deixa de ser fala depois da adaptação, e fala 15 dB acima dele é detectada.
  3. Silêncio digital nunca é fala, e a volta do silêncio para a fala é detectada em até 200 ms. Os testes atuais passam sem enfraquecer.
  4. O relatório diz os limites que restam (por exemplo, música alta conta como fala).
- **Fora do escopo:** mudar o Silero ou ativá-lo por padrão.

### T42: Aviso de áudio do sistema zerado no meio da sessão · Marco 0 (robustez)

- **Status:** ✅ concluída, aviso do sistema validado em hardware 2026-12-28 (o do mic, só por testes) · commit `2e74039` · **Lote 9** · **Depende de:** nada.
- **Área:** `crates/core/kage-core-audio/src/watchdog.rs` e `src/ingest.rs` (só a ligação do watchdog).
- **Exceções:** nenhuma. O evento continua sendo `AudioSilenceWarning`.
- **Ler:** `TccSilenceWatchdog`, que se desarma para sempre no primeiro som; o ponto do `ingest.rs` que publica o aviso.
- **Critérios de aceite:**
  1. Depois de já ter havido som, 10 s seguidos de zeros absolutos no sistema geram **um** aviso; ele só rearma quando o som volta.
  2. O texto é neutro: pode ser só um vídeo pausado, e a gravação continua. O aviso de permissão da janela inicial não muda.
  3. No mic, a mesma regra, com texto que cite mudo ou dispositivo.
  4. Testes: um aviso por sequência, rearme, silêncio não absoluto não dispara, lacuna preenchida por nós não conta. Disco antes da análise intacto.
- **Fora do escopo:** reconstruir o tap por causa de zeros.

### Lote 8 (aprovado pelo mantenedor em 2026-12-21): segurança de dependências e pendências dos lotes 6 e 7

**Triagem do Dependabot (12 alertas abertos, 3 crates, mesmas versões na `main` e no branch):**

| Crate (lock) | Alertas | Decisão do mantenedor (2026-12-21) |
|---|---|---|
| `zip` 8.6.0 | #3 crítico, #4, #6, #7 altos, #5 moderado (`Cargo.lock`); #8–#12 repetem no `Cargo.toml` do converter | **Rota D: dispensar.** O `docx-rs` 0.4.22 (a última) exige `zip ^8.6.0`, então 9.x não entra por upgrade. Todos os avisos são de **leitura/extração** de ZIP (ZIP64, symlinks, AES, *zip cloaking*); o `docx-rs` só usa `ZipWriter` no `pack`, e o único `ZipArchive` do repositório está nos testes, sobre o DOCX gerado por nós. Reavaliar quando o `docx-rs` publicar uma versão com `zip` 9. Sem T36. |
| `serde_yml` 0.0.12 / `libyml` 0.0.5 | #2 moderado, #1 alto: *unsound* e sem manutenção, sem versão corrigida | **Trocar por `serde-saphyr` 3.1.0** (T35). Desvio da RFC 07 §1 (linha do "Parser YAML"), a registrar no fechamento. |

| Tarefa | Área | Por quê junto |
|---|---|---|
| **T35** | `kage-mod-converter` (`markdown.rs`, `Cargo.toml`), `kage-mod-summarizer` (`templates.rs`, `Cargo.toml`), `Cargo.lock` | Áreas disjuntas: módulos de documento (T35), CLI + STT (T37), core de áudio (T38), manifestos e CI (T39). Conflitos só mecânicos: `Cargo.lock` (T35 e T39) e `lib.rs` (adição) |
| **T37** | `kage-core-cli` (`record.rs`, `record/stream_notice.rs`, `lib.rs`, `main.rs` só o comentário, `speech_text.rs`, `examples/live_probe.rs`), `kage-core-stt` (`sequential.rs`, `lib.rs`, módulo novo) | |
| **T38** | `kage-core-audio` (`ingest.rs`, `dsp.rs`) | |
| **T39** | `Cargo.toml` de `kage-mod-scheduler`, `kage-mod-voice-studio`, `kage-mod-dictation`, `kage-mod-mcp`; `.github/workflows/ci.yml`; `Cargo.lock` | |

**Lote 8 integrado (2026-12-21), nesta ordem:** T38 `6c2bf6a` + `d08af45`, T37 `da62338`, T39 `cec2ebd`, T35 `f50596c` (sem conflito; o `Cargo.lock` mesclou sozinho). **Dependabot:** alertas do `zip` (#3 a #12) dispensados no GitHub como `not_used`; #1 e #2 (`libyml`, `serde_yml`) saem da `main` quando o branch chegar nela. **Pendências do lote 6 e 7 que fecharam:** `stream_notice` no CI Linux, comentário de `needs_tcc`, `SequentialStats.finals`, silêncio de lacuna longa em memória, atraso do reamostrador da análise, 6 dependências não usadas, `actions/cache` com Node 24. **Continua aberto:** o rpath do Swift nos testes `macos-live` (`build.rs` do mantenedor), um marcador no meio de texto real (T32), uma trilha que atrasa a entrega sem parar de capturar (T31).

**Ordem de integração:** T38 (revisor independente), T37, T39, T35. **Fora do lote:** o `build.rs` do `kage-core-cli` com `-rpath /usr/lib/swift` (continua modificado e não commitado na árvore do mantenedor; decisão pendente sobre cobrir também os binários de teste do `macos-live`). Corrigido no orquestrador antes do lote: `fix(storage)` do fsync do diretório quando o destino do FLAC não tem pai (`f0c3630`, com teste).

### T35: Trocar o parser YAML por `serde-saphyr` · Marco 2 (segurança de dependências)

- **Status:** ✅ concluída · **Lote 8** · **Depende de:** nada. · **Commit:** `eb402d4` (integrado em `f50596c`). `serde_yml`, `libyml` e `anyhow` saem do lock; `serde-saphyr =3.1.0` (`default-features = false`, `deserialize`). Opções de compatibilidade: `strict_booleans`, `allow_numeric_underscores: false`, `leading_zero_numbers_as_strings`, `MergeKeyPolicy::AsOrdinary`, `NonFiniteFloatPolicy::PassThrough`; teto de 256 KiB e orçamento baixo (profundidade 24, 20 mil eventos/nós, 200 aliases). 13 testes hostis no converter e 4 no summarizer, cada um com limite de 10 s. Diferenças que restam (mais permissivas): tab no início da linha aceito; chave inteira no template do summarizer aceita; inteiro abaixo de `i64::MIN` vira float. `yaml_options()` e `MAX_FRONTMATTER_BYTES` estão duplicados nas duas crates.
- **Área:** `crates/modules/kage-mod-converter/src/markdown.rs` e `Cargo.toml`; `crates/modules/kage-mod-summarizer/src/templates.rs` e `Cargo.toml`; `Cargo.lock` (só pelo cargo).
- **Exceções:** os testes dessas duas crates. Nenhum outro arquivo.
- **Dependência aprovada pelo mantenedor:** `serde-saphyr = "=3.1.0"` (versão exata, sem outras dependências novas diretas; as transitivas dela entram pelo lock). Pode ser preciso ajustar `default-features` (só desserialização). O `rust-version` dela é 1.89 e o toolchain é 1.100.
- **Ler:** `markdown.rs` (`split_frontmatter`, `yaml_value_to_json`, os testes de frontmatter), `templates.rs` (a leitura do frontmatter dos templates), a documentação do `serde-saphyr` (em especial as opções/orçamento contra alias e aninhamento excessivos), alertas Dependabot #1 e #2 em `tarefas.md` (Lote 8).
- **Critérios de aceite:**
  1. `serde_yml` e `libyml` somem do `Cargo.lock` (`cargo tree --workspace --locked -i serde_yml` e `-i libyml` falham com "did not match any packages").
  2. **Comportamento preservado:** os testes de frontmatter existentes passam sem enfraquecer; YAML inválido continua virando frontmatter vazio; chaves que não são texto continuam ignoradas; tags (`!!str`, `!custom`) continuam virando o valor sem a tag; número, booleano, nulo, lista e mapa aninhado convertem como antes.
  3. **Entrada hostil não derruba nem trava:** testes (nome citado no relatório) com aninhamento muito profundo, expansão de alias exponencial (*billion laughs*), escalar de vários MiB, chaves duplicadas e bytes inválidos: nenhum pânico, resposta em tempo limitado (use os limites do `serde-saphyr`; se o padrão for frouxo, configure-os) e o resultado é frontmatter vazio ou o valor truncado, nunca memória sem teto.
  4. O summarizer lê o frontmatter dos templates com o mesmo resultado de antes (testes existentes de `templates.rs` verdes).
  5. Sem `unsafe` novo, sem `#[allow]` para calar o clippy.
- **Fora do escopo:** outros parsers de YAML do repositório (não há), mudar o contrato público do `DocumentIr` ou dos templates, qualquer outra dependência.

### T37: Pendências da CLI e do STT (lotes 6 e 7) · Marco 1

- **Status:** ✅ concluída · **Lote 8** · **Depende de:** T32 e T33 integradas. · **Commit:** `ae3a5d4` (integrado em `da62338`). `stream_notice` virou módulo da lib (os 7 testes rodam sem `macos-live`, logo no CI Linux); `has_speech` em `kage_core_stt::speech_text`, reexportado pela CLI; `SequentialStats.finals` só conta finais com fala (`finals_without_speech_are_forwarded_but_not_counted`); comentário de `needs_tcc` corrigido. O teste `a_punctuation_only_final_is_not_a_phrase` (`recording.rs`) passou de `finals == 2` para `1` (o `2` era a pendência da T32).
- **Área:** `crates/core/kage-core-cli/src/` (`record.rs`, `record/stream_notice.rs` e o destino novo dele, `lib.rs`, `speech_text.rs`, `main.rs` **só o comentário** de `Command::needs_tcc`) e `examples/live_probe.rs`; `crates/core/kage-core-stt/src/` (`sequential.rs`, `lib.rs`, um módulo novo para o `has_speech`).
- **Exceções:** os testes dessas crates. **Não** mexa no `build.rs` da `kage-core-cli` (modificação do mantenedor, fora do lote).
- **Ler:** as pendências T32, T33 e T34 do "Lote 7" acima; `speech_text.rs`; `stream_notice.rs` e como `record.rs` e o `live_probe.rs` o incluem (`mod` e `#[path]`); `SequentialStats` e o ponto onde `finals` é incrementado em `sequential.rs`; o comentário de `needs_tcc` e o `speech status`.
- **Critérios de aceite:**
  1. **`stream_notice` na lib:** o módulo passa a fazer parte da biblioteca `kage_core_cli` (público o bastante para o exemplo), o `live_probe.rs` o usa pela lib e perde o `#[path]`. Os 7 testes dele rodam **sem a feature `macos-live`** (`cargo test -p kage-core-cli --lib stream_notice`), logo no CI Linux. O comportamento do `record` não muda.
  2. **Comentário de `needs_tcc`** descreve o que o código faz hoje: `speech status` pede a permissão quando ela está `NotDetermined`, e só consulta com `--no-prompt` (ver T34 e o teste de `needs_tcc` em `main.rs`). Nenhuma mudança de lógica.
  3. **`SequentialStats.finals` só conta finais com fala.** O `has_speech` sobe para a `kage-core-stt` (módulo próprio, por exemplo `speech_text`), e a CLI o reexporta (`pub use`) para que `kage_core_cli::speech_text::has_speech` continue valendo. Teste com o motor falso emitindo `"."`, `"[BLANK_AUDIO]"` e um texto real: `finals == 1`; `submitted` e `timeouts` não mudam; os finais continuam sendo repassados como antes (o filtro de saída é da CLI).
  4. Os testes do `has_speech` vão junto para a crate nova do módulo, sem perder nenhum caso.
- **Fora do escopo:** um marcador entre texto real (continua no texto); mexer na lógica do `SequentialRecognizer`; o `build.rs`.

### T38: Lacunas longas e atraso do reamostrador no `ingest.rs` · Marco 0 (robustez)

- **Status:** ⏳ hardware (roteiro [`como-testar.md` §2u](como-testar.md)) · **Lote 8** · **Depende de:** T31 integrada. · **Commits:** `daab45f` + `682af73` (integrados em `6c2bf6a` e `d08af45`). Lacuna de 20 min: pico de memória pendente de 588 MiB para 1,34 MiB; erro do `stream_ms` da análise de 10–15 ms para menos de 1 ms; WAV a 44,1 kHz de 11,7 ms para 0. **Revisor independente (2 rodadas):** a 1ª achou 1 importante (o alinhamento no meio da lacuna punha silêncio numa trilha com pacotes ainda no anel, deslocando-a: WAV 6.000 ms contra 4.500) e 3 menores; o subagente refez a lacuna como "dívida" paga em pedaços, intercalada com a outra trilha, e a 2ª rodada (probes A/B/C e fuzz de 300 cenários, sem falha nem travamento) liberou. Compensou também o reamostrador do disco e acrescentou o atalho de silêncio na FFT (`process_silence`, igual bit a bit). **Fica registrado:** com a fila padrão da análise (5 s por trilha), uma lacuna muito longa enche o orçamento e o resto é descartado e contado em `analysis_dropped_ms`; a trilha com dívida não drena o próprio anel enquanto paga (lacuna próxima de 30 min com disco lento pode estourar o anel); com `max_track_lead_ms` menor que 250 ms o caminho `stuck` poderia reintroduzir o deslocamento (não reproduzido); a doc do módulo diz "~1 MiB" de pico, mas com backlog no anel da outra trilha o pico chega a ~5 s por trilha.
- **Área:** `crates/core/kage-core-audio/src/ingest.rs` e `src/dsp.rs`.
- **Exceções:** nenhuma. `recorder.rs`, a ponte Swift, a CLI e o bus não mudam.
- **Ler:** a pendência "T31" do "Lote 7" acima; `fill_gap_before`, `push_silence`, `DiskPath`, `insert_alignment_silence`, `run`; `dsp.rs`; fichas da T24, T28 e T31; a API do reamostrador usado (`rubato`: o atraso de saída, `output_delay`).
- **Critérios de aceite:**
  1. **Lacuna longa em pedaços:** o silêncio de uma trilha que para e volta (ou que as duas param juntas) é escrito no `.wav.part` **entre os pedaços** (no máximo ~1 s de áudio por vez), em vez de ficar inteiro em `disk_out`/`analysis_out` até o próximo `push`. Teste com uma lacuna de dezenas de minutos de relógio sintético: o pico do buffer pendente (medido por um contador ou gancho de teste) fica limitado ao tamanho do pedaço, e o WAV final continua com a duração do relógio (±50 ms).
  2. **Atraso do reamostrador da análise (~10 ms) compensado** com o `output_delay` do reamostrador: o `stream_ms` entregue ao sink não adianta nem atrasa por causa dele. Os testes de linha do tempo (`assert_timeline`) passam a exigir erro ≤ 5 ms na análise (hoje 10–15 ms), sem afrouxar o do WAV (0 ms a 48 kHz).
  3. **Garantias anteriores intactas:** bloco no disco antes da análise (T24), sink lento não atrasa a gravação (T28), análise do mic espera no máximo `max_track_lead_ms` por uma trilha parada e invariante da linha do tempo (T31). Todos os testes existentes passam sem enfraquecer.
  4. O relatório diz o que foi medido: pico de memória na lacuna longa antes e depois, e o erro de `stream_ms` antes e depois.
- **Fora do escopo:** o caso de uma trilha que atrasa a entrega sem parar de capturar (desfazer exigiria descartar áudio); mudar o laço de disco síncrono; o watchdog da ponte.

### T39: Dependências não usadas e `actions/cache` com Node 24 · Marco 1 (higiene)

- **Status:** ✅ concluída (o `actions/cache@v6` só se confirma no CI, depois do push) · **Lote 8** · **Depende de:** nada. · **Commit:** `7346cf9` (integrado em `cec2ebd`). As 6 linhas saíram (confirmadas por `grep`; sobram só comentários `//!`), `Cargo.lock` com −6 linhas e nenhuma versão subindo; as 2 ocorrências de `actions/cache` viraram `@v6` e o comentário do cabeçalho do `ci.yml` foi ajustado no fechamento.
- **Área:** `Cargo.toml` de `kage-mod-scheduler`, `kage-mod-voice-studio`, `kage-mod-dictation` e `kage-mod-mcp`; `.github/workflows/ci.yml`; `Cargo.lock` (só pelo cargo).
- **Exceções:** nenhuma.
- **Ler:** a pendência "Manifestos" do "Onda 2: lote 4" acima; os `use` de cada uma dessas crates.
- **Dependências a remover** (declaradas e não usadas; **confirme cada uma** com `grep` no `src/`, nos `tests/` e nos `examples/` antes de remover, e pare se alguma for usada): scheduler → `kage-core-storage` e `kage-mod-converter`; voice-studio → `kage-core-stt`; dictation → `kage-core-audio` e `kage-core-stt`; mcp → `kage-core-storage`.
- **Critérios de aceite:**
  1. As 6 linhas saem dos manifestos; `cargo build --workspace --locked` e a suíte completa passam; `./scripts/verify-boundaries.sh` verde.
  2. O `Cargo.lock` muda só pelo que o cargo remove (nenhuma versão sobe).
  3. As duas ocorrências de `actions/cache@v4` em `ci.yml` viram `actions/cache@v6` (o `action.yml` do tag `v6` declara `using: 'node24'`; conferido pelo orquestrador em 2026-12-21). Nada mais no workflow muda.
- **Fora do escopo:** fixar ações por SHA; `.github/dependabot.yml`; atualizar qualquer outra dependência.

### T31: Linha do tempo da análise igual à do arquivo · Marco 1 (qualidade da transcrição)

- **Status:** ✅ concluída · **Validada em hardware 2026-12-21** (sessão `ed28b5f0`, 90 s com pausa no vídeo): os `start_ms` do `SystemAudio` ao vivo e do Whisper sobre o arquivo batem (31.744, 41.760 e 51.776 ms exatos; o 1º difere 0,4 s, segmentação), e `audio_seconds` 90,013. Antes eram 8,96 s de diferença. · **Lote 7** · **Depende de:** T28 integrada. · **Commits:** `e86a280` + `b7e32d0` (integrados em `8f08168` e `a9b5d24`). `T0` = 1º pacote de qualquer trilha; a trilha atrasada insere ela mesma o silêncio de alinhamento pelos seus dois reamostradores (o alinhador vira rede de segurança, com folga de 250 ms); orçamento da fila da análise por trilha. Teste (c) antigo: WAV de 20,5 s para 16 s (silêncio em dobro confirmado); o arquivo antigo também deslocava a trilha atrasada em −400 a −500 ms. Erro medido: 0 ms no WAV a 48 kHz, 10–15 ms no sink. Revisor: 1 bloqueante + 1 importante, corrigidos.
- **Área:** `crates/core/kage-core-audio/src/ingest.rs` e `crates/core/kage-core-audio/src/dsp.rs` (`DualTrackAligner`).
- **Exceções:** nenhuma. `recorder.rs`, a ponte Swift, a CLI e o bus não mudam.
- **Ler:** o achado "Linha do tempo da análise deslocada" acima; `ingest.rs` inteiro (`fill_gap_before`, `DiskPath`, `run`); `dsp.rs` (`DualTrackAligner`); fichas da T24 e da T28.
- **Critérios de aceite:**
  1. **Invariante:** uma amostra capturada no instante de host `T`, em qualquer trilha, fica no frame `(T − T0) × taxa` do WAV e chega ao sink com `stream_ms` correspondente, os dois com erro ≤ 20 ms. `T0` é o `host_time_ns` do 1º pacote de qualquer trilha da sessão.
  2. Testes com `host_time_ns` sintético para: (a) a trilha do sistema começando 9 s depois do mic; (b) o mic começando depois do sistema; (c) uma trilha parando 5 s no meio e voltando; (d) uma trilha parando até o fim.
  3. **Confirmar ou descartar a hipótese de silêncio em dobro:** quando uma trilha para no meio, o alinhador já a completa acima de `max_track_lead_ms`; quando ela volta, o `fill_gap_before` insere a lacuna inteira de novo. O relatório diz o que o teste (c) mostrou antes da correção.
  4. A duração do WAV continua igual à do relógio de parede (erro ≤ 50 ms) nos 4 cenários.
  5. As garantias da T24 e da T28 continuam: bloco no disco antes da análise, e a análise do mic espera no máximo `max_track_lead_ms` por uma trilha do sistema parada.
- **Fora do escopo:** o watchdog da ponte (T33); corrigir os timestamps de sessões já gravadas (`transcribe --session` refaz a partir do arquivo).

### T32: Descartar finais sem texto falado · Marco 1

- **Status:** ✅ concluída · **Validada em hardware 2026-12-21:** ao vivo (6 finais, 4 segmentos, nenhum `"."`) e pelo Whisper com o release recompilado (9 → 8 segmentos, o `"."` de 0–5 s sumiu; sessão `ed28b5f0`). · **Lote 7** · **Depende de:** nada. · **Commit:** `9f93d4d` (integrado em `167d82b`). `speech_text::has_speech` (tira marcadores em `[]`, `()`, `（）`, `【】` e exige um `is_alphanumeric`) usado no `record`, `transcribe`, `live` e `live_probe`; parciais sem fala também saem da legenda.
- **Área:** `crates/core/kage-core-cli/src/` (`recording.rs`, `transcription.rs`, `transcribe.rs`, `live.rs`: só os filtros de texto vazio) e `examples/live_probe.rs`.
- **Exceções:** nenhuma.
- **Ler:** os filtros `!e.text.trim().is_empty()` desses arquivos; a pendência "marcadores do Whisper" do lote 6.
- **Critérios de aceite:**
  1. Um helper único decide se um final tem fala: depois de tirar marcadores entre colchetes ou parênteses (`[BLANK_AUDIO]`, `[Música]`, `(risos)`), precisa sobrar pelo menos uma letra ou dígito. Todos os pontos acima o usam.
  2. Finais como `"."`, `"..."`, `"[BLANK_AUDIO]"` e `"(música)"` não entram no `transcript.json`/`.txt` nem na legenda ao vivo, e não contam como frase. Texto com acento, número ou ideograma (`"Ok."`, `"12"`, `"はい"`) continua.
  3. Testes unitários do helper e um teste de sessão com o motor falso emitindo `"."`.
- **Fora do escopo:** mudar o reconhecedor; filtrar alucinações do Whisper com texto real.

### T33: Watchdog do áudio do sistema ocioso · Marco 0 (robustez)

- **Status:** ✅ concluída · **Validada em hardware 2026-12-21:** rodada A (watchdog ligado) com uma linha `StreamRestarted` e uma "áudio do sistema ocioso"; rodada B (`KAGE_TAP_WATCHDOG=off`, 60,1 s, play depois do silêncio) sem nenhum `StreamRestarted` e com o áudio do sistema entrando sozinho quando o vídeo tocou (sessão `2026-12-21_16-56`). **Achado:** o tap ocioso volta sem reconstrução; a reconstrução ociosa (com recuo até 30 s) fica como seguro contra um travamento real, e desligá-la por padrão é decisão futura. · **Lote 7** · **Depende de:** nada. · **Commit:** `8a61052` (integrado em `263609b`). Recuo 3, 6, 12, 24, até 30 s sem frames; `KAGE_TAP_WATCHDOG=off`; `record`/`live_probe` mostram o 1º `StreamRestarted` e depois "áudio do sistema ocioso: nada tocando" (`record/stream_notice.rs`, incluído pelo `live_probe` via `#[path]`). ABI sem mudança.
- **Área:** `native/macos-bridge/Sources/KageMacAudio/ProcessTapCapture.swift` (watchdog) e a exibição de `StreamRestarted` em `crates/core/kage-core-cli/src/record.rs` e `examples/live_probe.rs`.
- **Exceções:** nenhuma. A ABI da ponte não muda.
- **Ler:** `checkStreams`/`restartSystem` no Swift; o achado "Watchdog do tap ocioso" acima.
- **Critérios de aceite:**
  1. Reconstruções seguidas do sistema **sem nenhum frame entre elas** recuam o intervalo (3 s, 6 s, 12 s, até 30 s). Um stall depois de frames fluindo continua sendo tratado em 1,5 s.
  2. A CLI mostra o 1º `StreamRestarted` de uma sequência ociosa e depois uma linha só ("áudio do sistema ocioso: nada tocando"), não uma linha a cada reconstrução; o `--json` e o bus continuam recebendo todos.
  3. Uma variável de diagnóstico (`KAGE_TAP_WATCHDOG=off`) desliga só a reconstrução por falta de frames, para o mantenedor testar se o tap volta sozinho quando o áudio começa.
  4. `swift build` verde; roteiro de hardware no relatório: `record` 60 s com 20 s de silêncio antes de tocar um vídeo, com e sem a variável, comparando quanto do início do vídeo entra no arquivo.
- **Fora do escopo:** trocar o tap por outra API; mudar o watchdog do mic.

### T34: `speech status` pede a permissão · Marco 1

- **Status:** ✅ concluída · **Validada em hardware 2026-12-21:** `--no-prompt` mostrou `NotDetermined` sem prompt (o binário recompilado tem identidade TCC nova); sem a flag, pediu e mostrou `Authorized` com os dois backends prontos; `--json` limpo. · **Lote 7** · **Depende de:** nada. · **Commit:** `85d64d0` (integrado em `b6a9069`). Trait `SpeechPlatform` com backend falso; `authorize_if_undetermined` compartilhado com o `ensure_speech_ready`; `--no-prompt` só consulta; no `--json` o aviso vai para o stderr.
- **Área:** `crates/core/kage-core-cli/src/live.rs` (só o `speech status`) e o teste dele.
- **Exceções:** nenhuma.
- **Ler:** `speech_status`/`SpeechStatus` e `ensure_speech_ready` em `live.rs`; a linha §2p da tabela de hardware acima.
- **Critérios de aceite:**
  1. Com a permissão `NotDetermined`, `kage-core speech status <locale>` pede a permissão (a mesma chamada do `ensure_speech_ready`, com a mensagem "Pedindo permissão…") e mostra o estado real depois. `--no-prompt` mantém o comportamento atual.
  2. Teste com o backend falso cobrindo os dois caminhos; a chamada real fica no roteiro de hardware.
- **Fora do escopo:** identidade TCC das CLIs (decisão 4 em aberto).

**Sublote 6b integrado (2026-12-16):** T26 `7981475`, T18 `0e4c45b`, T22 `a0aa7e5` (conflito de adição no `main.rs` resolvido pelo orquestrador). Checagens verdes (635 testes, 0 falhas, 7 ignorados; `swift build` ok). Ordem de integração do **6c: T28, T23**.

### T28: Análise num thread próprio · Marco 0 (robustez, AGENTS.md §3)

- **Status:** ✅ concluída · **Lote 6c** · **Depende de:** T24 integrada. · **Commit:** `08ac3d2` (integrado em `675acd6`). Sink no thread `kage-audio-analysis` com `sync_channel` limitado (5 s de áudio por trilha, teto de 4.096 blocos); fila cheia descarta o bloco **novo** de análise (`IngestReport.analysis_dropped_ms`), nunca áudio; fim da sessão drena com prazo de 5 s. Sink 10× mais lento que o tempo real: `dropped_frames == 0` e WAV completo. Latência extra: média 0,3–7 ms, máximo 5–42 ms. `record` mostra "análise desligada"/"análise descartada", também no `--json`. **Desvio:** o disco continua síncrono no laço (só a análise ganhou canal; RFC 01 §3.3.1 previa dois MPSC). Sem revisor independente.
- **Área:** `crates/core/kage-core-audio/src/ingest.rs`; em `crates/core/kage-core-cli/src/record.rs`, só a exibição de `analysis_disabled`/eventos `AudioAnalysisDisabled` no resumo, no `--json` e no `show_bus`.
- **Exceções:** nenhuma. `recorder.rs`, `lib.rs` do audio, `recording.rs` e o bus não mudam.
- **Ler:** `AGENTS.md` §3; ficha e status da T24 (revisão incluída); `ingest.rs` inteiro; RFC 01 §3.3 (canais de disco e análise); `kage-core-cli/src/record.rs`.
- **Critérios de aceite:**
  1. O `AnalysisSink` roda num thread próprio, alimentado por um canal **limitado** a partir do laço de ingestão. O laço só escreve no disco e envia; nunca espera o sink.
  2. **Sink lento não atrasa a gravação:** com um sink que dorme 10× o tempo real, a gravação de N segundos termina com `dropped_frames == 0` no anel e o WAV completo (teste em tempo real com margem para CI lento). Quando o canal enche, descarta-se **análise** (com contador no `IngestReport`, por exemplo `analysis_dropped_ms`), nunca áudio.
  3. Continuam valendo as garantias da T24: bloco no disco antes de chegar ao sink (agora: antes de entrar no canal), pânico do sink isolado (o thread de análise morre sozinho, o evento sai e a gravação continua), `Drop` do sink fora do thread de gravação.
  4. O fim da sessão drena o canal com prazo (por exemplo 5 s): o sink recebe o que está na fila; passado o prazo, o resto é descartado e contado.
  5. **CLI:** `record` mostra "análise desligada: <motivo>" e "análise descartada: N ms" quando houver, também no `--json`.
  6. Latência extra da análise em operação normal medida e no relatório (meta: média < 20 ms).
- **Fora do escopo:** mover o VAD para fora do processo; mudar o `SequentialRecognizer`.

### T23: `transcribe --engine whisper` · Marco 1

- **Status:** ✅ concluída · **Validada em hardware 2026-12-18** (§2r): arquivo e `--session` com `--engine whisper --model whisper-tiny`, nenhum worker vivo depois. · **Lote 6c** · **Depende de:** T16, T17, T18, T26 e T29 integradas. · **Commit:** `1413ec1` (integrado em `3dcb5e0`). `transcribe --engine apple|whisper [--model] [--worker]`; worker por `--worker` > `KAGE_WORKER_STT` > ao lado do `current_exe()`; modelo verificado no diretório do `ModelManager`; o worker é aquecido (1 s de silêncio) antes de criar a sessão, o que pega o worker compilado sem a feature `whisper`. Sem TCC e sem `macos-live`. `SttEngine::failure`: falha do STT não grava transcript parcial (arquivo: sessão fechada sem transcript; sessão: transcript antigo intacto). 2 testes `#[ignore]` com o worker real + `FakeEngine` (rodados pelo subagente). Sem revisor independente.
- **Área:** `crates/core/kage-core-cli/src/{transcribe.rs, transcription.rs}`; em `main.rs`, só os argumentos do `transcribe`; `crates/core/kage-core-cli/Cargo.toml` (se precisar de feature).
- **Exceções:** nenhuma. `record` com Whisper fica fora (a T28 mexe no `record.rs`).
- **Ler:** fichas da T17, T18, T26 e T29; `kage-core-stt/src/whisper_worker.rs` (`WhisperWorkerConfig`, `WhisperWorkerProvider`) e `src/models.rs` (catálogo: `whisper-large-v3-turbo-q5_0`, `whisper-tiny`); `transcription.rs` (`retranscribe_session`, motor falso); `como-testar.md` §2k.
- **Critérios de aceite:**
  1. `kage-core transcribe <arquivo>|--session <id> --engine whisper [--model <id-do-catálogo>]` (padrão `--engine apple`). O modelo vem do diretório de modelos do `ModelManager` (padrão `whisper-large-v3-turbo-q5_0`); modelo ausente dá erro que cita `kage-core models download <id>`.
  2. O binário `kage-worker-stt` é localizado ao lado do `current_exe()`, com override por `KAGE_WORKER_STT` (ou flag); ausente dá erro claro que cita como compilá-lo (`cargo build -p kage-worker-stt --features whisper-metal --release`).
  3. Cada canal vai ao worker com o idioma do canal (`--lang`/`--lang-remote`); os segmentos saem com `language` (T29) e `provider` do Whisper. O bleed gate continua valendo no estéreo.
  4. O Whisper não pede permissão do macOS: o `transcribe --engine whisper` não deve entrar no relançamento do TCC (`needs_tcc`).
  5. Testes sem o motor real: a seleção do motor, a localização do worker e do modelo, e os erros (binário ausente, modelo ausente, worker sem a feature `whisper`). Se for viável, um teste que usa o worker com o `FakeEngine` por caminho configurável (por exemplo o binário compilado em `target/`, apontado por variável de ambiente), marcado `#[ignore]` com o motivo se depender de build prévio.
  6. Roteiro de hardware no relatório: com `cmake`, compilar o worker com `whisper-metal`, baixar o `whisper-tiny`, rodar `transcribe --engine whisper` num arquivo e numa sessão.
- **Fora do escopo:** `record` com Whisper ao vivo; escolher o motor automaticamente.

### T26: Crate `kage-worker-protocol` · Marco 1 (estrutura)

- **Status:** ✅ concluída · **Lote 6b** · **Depende de:** T17 e T25 integradas. · **Commit:** `9eaff67` (integrado em `7981475`). `cargo tree -p kage-core-stt --all-features` não mostra mais `kage-worker-stt` nem `whisper-rs`; o worker mantém `kage-core-stt` só em `[dev-dependencies]`. O `whisper.rs` virou módulo do binário (nunca compilado aqui, sem `cmake`).
- **Área:**
  - `crates/core/kage-worker-protocol/**` (nova);
  - `crates/core/kage-worker-stt/**`;
  - `crates/core/kage-core-stt/Cargo.toml` e, em `crates/core/kage-core-stt/src/whisper_worker.rs`, só os `use` do protocolo;
  - no `Cargo.toml` da raiz, só a linha da crate nova em `members`.
- **Exceções:** nenhuma. `scripts/verify-boundaries.sh` já varre `crates/core/*`; se precisar mudar, pare.
- **Ler:** ficha e status da T17; `kage-worker-stt/src/protocol.rs`, `src/lib.rs`, `Cargo.toml`; `kage-core-stt/src/whisper_worker.rs`; `kage-mod-converter/src/pdf/protocol.rs` (protocolo irmão da T21, só leitura).
- **Critérios de aceite:**
  1. O protocolo IPC (quadros, tipos, tetos, encode/decode e testes dele) mora em `kage-worker-protocol`, sem dependência de `whisper-rs`, `tokio` ou outra crate `kage-*`.
  2. `kage-core-stt` depende de `kage-worker-protocol` e **não** mais de `kage-worker-stt`: `cargo tree -p kage-core-stt` não mostra `kage-worker-stt` (teste ou comando no relatório). O ciclo stt ↔ worker some; o worker pode continuar com `kage-core-stt` em `[dev-dependencies]` para os testes de integração.
  3. O `whisper.rs` (motor) fica só no worker, atrás da feature `whisper`; a lib do worker deixa de ser necessária para o cliente.
  4. Os testes atuais do protocolo, do worker e do `WhisperWorkerProvider` passam sem enfraquecer (movidos, não removidos).
- **Fora do escopo:** unificar com o protocolo do PDF; mudar o formato do quadro.

### T22: Pendências da T10 (Apple Speech) · Marco 1

- **Status:** ✅ concluída · **Validada em hardware 2026-12-18** (§2p): `install`, mensagem do idioma sem assets, backend visível e silêncio sem `[erro 1110]`. O `status` antes da 1ª permissão ficou para a T34. · **Lote 6b** · **Depende de:** T10 integrada (a validação em hardware da T10 continua pendente; esta tarefa não depende do resultado). · **Commit:** `9e26c2f` (integrado em `a0aa7e5`, conflito de adição no `main.rs` resolvido pelo orquestrador). `kage-core speech status|install <locale>`; backend visível no `record`/`live_probe`; mensagens citam o comando; `teardown` do analyzer em toda falha (Swift); "nenhuma fala detectada" (`kAFAssistantErrorDomain` 1110 e 203) vira final vazio via `KAGE_SPEECH_ERR_NO_SPEECH = -8` (**ABI do Speech v3**). Achado: o binário de teste com `macos-live` não acha `libswift_Concurrency.dylib` (falta rpath em `build.rs`); rodar com `DYLD_FALLBACK_LIBRARY_PATH=/usr/lib/swift`.
- **Área:**
  - `crates/core/kage-core-stt/src/**`, **exceto** `whisper_worker.rs` e `Cargo.toml` (T26);
  - `native/macos-bridge/**`;
  - `crates/core/kage-core-cli/src/{main.rs, live.rs, record.rs}` e `examples/live_probe.rs`.
- **Exceções:** nenhuma. `transcribe.rs` e `transcription.rs` são da T18.
- **Ler:** ficha e status da T10; `kage-core-stt/src/apple.rs` e `src/sequential.rs`; `native/macos-bridge` (alvos Speech); `kage-core-cli/src/live.rs`; `como-testar.md` §2j.
- **Critérios de aceite:**
  1. **Subcomando** para baixar os assets do `SpeechAnalyzer` de um idioma: por exemplo `kage-core speech install <locale>` (chama `install_locale_assets`; download só quando pedido) e `kage-core speech status <locale>`. Testes de parsing do `clap`; a chamada real fica no roteiro de hardware.
  2. **Backend visível:** `live_probe` e `record` mostram qual backend está em uso (`SpeechAnalyzer` ou `SFSpeechRecognizer`), por canal se diferirem.
  3. **Mensagem:** `ensure_speech_ready` cita o analyzer e o comando do item 1 quando faltarem os assets.
  4. **Vazamento:** quando a finalização do `SpeechAnalyzer` falha, a sessão e os recursos nativos são liberados (Swift e Rust). Teste do lado Rust com o backend falso, se existir; senão, o relatório descreve a correção e o roteiro de hardware a confirma.
  5. **Fala vazia:** "nenhuma fala detectada" (erro do reconhecedor para áudio sem fala) vira um final vazio, não `[erro N: …]`, e não entra no `transcript.txt`. Teste de mapeamento do código de erro.
  6. `swift build --package-path native/macos-bridge` e `cargo clippy -p kage-core-cli --features macos-live --all-targets -- -D warnings` verdes.
- **Fora do escopo:** tornar o `SequentialRecognizer` paralelo; Whisper na CLI (T23).

### T18: `kage-core transcribe --session <id>` (retranscrever) · Marco 1

- **Status:** ✅ concluída · **Validada em hardware 2026-12-18** (§2q, Apple e Whisper). · **Lote 6b** · **Depende de:** T01, T06, T16 e T29 integradas. · **Commit:** `e3caf64` (integrado em `0e4c45b`). `SessionStore::replace_transcript` (valida tudo antes, grava os arquivos por escrita atômica, troca o índice numa transação; em erro devolvido, restaura os 3 arquivos) e `find_sessions_by_id_prefix`. Falha injetada em 4 pontos testada. **Limite documentado:** se o processo morrer entre os arquivos e o commit, disco e índice podem divergir até a próxima troca/reindexação (`transcript.prev.json` guarda o antigo). Retranscrever não muda `metadata.json` nem reagenda o resumo.
- **Área:**
  - `crates/core/kage-core-cli/src/{transcribe.rs, transcription.rs}` e, em `main.rs`, só os argumentos do `transcribe`;
  - `crates/core/kage-core-storage/src/session_store.rs` (API nova de substituição do transcript) e `src/lib.rs` (reexport, se preciso).
- **Exceções:** nenhuma. `live.rs`, `record.rs` e `kage-core-stt` são da T22.
- **Ler:** ficha da T01 e da T16; `transcribe.rs`/`transcription.rs`; `session_store.rs` (`append_segments`, `finalize_session`, `transcript.json`/`.txt`, FTS, reconstrução do índice); ficha da T29.
- **Critérios de aceite:**
  1. `kage-core transcribe --session <id>` (prefixo de id aceito se único) relê o áudio final da sessão (`audio.flac`, ou `audio.wav` se a conversão falhou) e transcreve de novo, com as mesmas opções do `transcribe` de arquivo (`--lang`, `--lang-remote`, bleed gate, `--channel` para mono). `--session` e o caminho de arquivo são mutuamente exclusivos (erro claro).
  2. **Storage:** `replace_transcript(session_id, segments)` troca os segmentos da sessão no índice (linhas e FTS) e reescreve `transcript.json`/`transcript.txt`, tudo atômico: em falha, o transcript antigo continua intacto (teste com falha injetada). O transcript anterior fica salvo como `transcript.prev.json` (só o último).
  3. A busca (`search`) acha termos do transcript novo e não acha os que só existiam no antigo (teste).
  4. Sessão inexistente, sessão ainda ativa (`.part`) ou sem áudio: erro claro e código ≠ 0.
  5. Testes com o `EchoStt`/motor falso, sem Apple Speech real; roteiro de hardware no relatório.
- **Fora do escopo:** `--engine whisper` (T23); retranscrever várias sessões de uma vez; diarização.

### T29: Campo `language` no `TranscriptSegment` · Marco 1 (decisão do mantenedor, 2026-12-16)

- **Status:** ✅ concluída · **Hardware 2026-12-18:** `language: "pt-BR"` gravado pelo `record` e pelo Whisper; e, em 2026-12-21, `en-US` nos 5 segmentos `SystemAudio` de `record --lang pt-BR --lang-remote en-US` (sessão `2026-12-21_16-56`). · **Lote 6a** · **Depende de:** T16 integrada. · **Commits:** `156ca0a` + `6be4fd7` (integrados em `c9d9785` e `d4a4ce9`; o segundo com exceção de área para uma chamada no `record.rs`, omissão da ficha). Migração `core_storage` v4: `ALTER TABLE transcript_segments ADD COLUMN language TEXT`. `SttStreamEvent` não ganhou idioma: ele vem de quem monta a sessão do canal (`to_segment_in`). Whisper: idioma do pedido, senão o da configuração, senão `None`.
- **Área:**
  - `crates/core/kage-core-bus/src/lib.rs`: só o `TranscriptSegment` (e testes de serde dele);
  - `crates/core/kage-core-storage/**`, exceto `src/vault/**`, `src/router_jobs.rs` e `src/pipeline_jobs.rs`; migração nova `core_storage` v4 (`0004_…sql`);
  - `crates/core/kage-core-stt/src/streaming.rs` e `src/whisper_worker.rs`: só onde o segmento é construído;
  - `crates/core/kage-core-cli/src/{transcription.rs, recording.rs, live.rs}`.
- **Exceções:** nenhuma. `main.rs` e `lib.rs` da CLI não mudam (a T19 mexe neles). Se outro arquivo precisar mudar para compilar, pare e descreva.
- **Ler:** `kage-core-bus` (`TranscriptSegment`); RFC 07 §3.3 (DDL de `transcript_segments`); `session_store.rs` (`append_segments`, leitura do índice, `transcript.json`); `kage-core-cli/src/recording.rs` e `transcription.rs` (`ChannelLanguages`, da T16); ficha da T16.
- **Critérios de aceite:**
  1. `TranscriptSegment` ganha `language: Option<String>` (tag BCP-47, por exemplo `pt-BR`), com `#[serde(default, skip_serializing_if = "Option::is_none")]`. Um `transcript.json` antigo, sem o campo, continua sendo lido (teste).
  2. **Storage:** migração `core_storage` v4 acrescenta `language TEXT` (nulo) a `transcript_segments`.
     - `append_segments` grava o campo, a leitura o devolve, e o `transcript.json` o inclui.
     - Teste de atualização de um banco v3 com dados para v4, sem perda; rodar a migração de novo não faz nada; o teste de contagem/versão é atualizado com o motivo.
     - A reconstrução do índice a partir do disco preserva o idioma.
  3. **CLI:** `record` e `transcribe` preenchem o idioma de cada segmento com o locale do canal (`--lang` para Você, `--lang-remote` para Remoto). Testes com o `EchoStt`: segmento "Você" com `pt-BR` e "Remoto" com `en-US`.
  4. **STT:** os provedores que constroem segmentos (`streaming.rs`, `whisper_worker.rs`) preenchem o idioma quando o conhecem (o pedido ou o resultado), senão `None`.
  5. O `transcript.txt` continua igual (o idioma não aparece no texto).
- **Fora do escopo:** detecção automática de idioma; exibir o idioma no `search`.

### T30: Checkout do CI num repositório SHA-256 · Marco 1 (empacotamento)

- **Status:** ✅ concluída · **Confirmada no GitHub 2026-12-18** (run 50289365775 verde). · **Lote 6a** · **Depende de:** T20 integrada. · **Commit:** `d4e877b` (integrado em `7795dde`). Checkout por `git` explícito (`--object-format=sha256`, fetch do commit, token só no processo do fetch via `GIT_CONFIG_*` e mascarado); em PR, testa o `head.sha`. Testado localmente num repositório SHA-256 via `file://`; o header HTTPS real só roda no GitHub.
- **Área:** `.github/workflows/ci.yml`.
- **Exceções:** nenhuma.
- **Contexto:** o 1º run (49834538613, 2026-12-16) falhou no checkout do job `linux`: o repositório usa `objectformat = sha256`, e o `actions/checkout@v4` faz `git init` em SHA-1 e depois `git fetch origin +<sha-256>`, que responde "couldn't find remote ref". O job `macos` não conseguiu runner (capacidade do GitHub).
- **Critérios de aceite:**
  1. Os dois jobs fazem o checkout sem o `actions/checkout`, com passos `git` explícitos: `git init --object-format=sha256`, `git remote add`, `git fetch --depth=1 origin "$GITHUB_SHA"` e `git checkout --detach FETCH_HEAD`.
     - Autenticação pelo `${{ github.token }}` via `http.extraheader` só na linha do fetch, sem gravar o token no `.git/config` e sem imprimi-lo.
     - Funciona em `push` e `pull_request` (no PR, buscar o `github.event.pull_request.head.sha`, ou documentar o comportamento).
  2. O resto do workflow não muda: permissões somente leitura, sem segredos, sem `pull_request_target`.
  3. Validação local: `ruby -e 'require "yaml"; YAML.load_file(ARGV[0])'` (ou equivalente disponível) e, se houver, `actionlint`. Os comandos de checkout são testados num repositório SHA-256 local criado no próprio teste (por exemplo `git init --object-format=sha256` + `file://`), e o relatório mostra a saída.
  4. Comentário no topo do workflow explicando por que não usa `actions/checkout`.
- **Fora do escopo:** mudar o formato do repositório; Dependabot; ações por SHA.

### T27: Promover o `RichDoc` ao `ir.rs` · Marco 2, fatia 3

- **Status:** ✅ concluída · **Lote 6a** · **Depende de:** T13 e T21 integradas. · **Commit:** `c37e2fc` (integrado em `96e38b9`). `DocumentIr` com `IrBlock`/`IrInline`/`DocumentMeta`; `rich.rs` removido; `emit.rs` concentra `safe_url`, `Budget` e limites. PDF de referência idêntico byte a byte (69.042 bytes), fonte Typst e XML do DOCX iguais. HTML/TXT ganharam a estrutura (links só com `safe_url`). Corrigidos de passagem: injeção de atributo na linguagem do bloco de código no HTML e pânico com frontmatter fechado no fim do arquivo. **Desvios da RFC 04 §3.3.1:** tarefa é `ListItem.checked`, imagem é inline, sem `TimestampRef`/`timed_segments`.
- **Área:** `crates/modules/kage-mod-converter/**`, exceto `src/pdf/**` (T04/T21) e `src/bin/**`.
- **Exceções:** nenhuma.
- **Ler:** RFC 04 §3.3.1–§3.3.4; `src/ir.rs`, `src/markdown.rs`, `src/typst_emit.rs`, `src/typst_emit/rich.rs`, `src/docx.rs`, `src/render.rs`; ficha e status da T13.
- **Critérios de aceite:**
  1. O `DocumentIr` passa a ser estruturado (blocos e inlines: títulos, parágrafos com ênfase/negrito/código/links, listas ordenadas/não ordenadas/de tarefas com aninhamento, tabelas, citações, blocos de código, linha horizontal, notas de rodapé, imagens como texto alternativo). `markdown.rs` produz esse IR numa só leitura do Markdown.
  2. Os emissores Typst e DOCX consomem o IR; o `RichDoc` e a segunda leitura via `comrak` somem.
  3. HTML/TXT/SRT/VTT continuam passando nos testes atuais, sem enfraquecê-los (testes atualizados, não removidos).
  4. Os limites da T13 continuam: orçamento global de nós/bytes, `MAX_DEPTH`, URL ≤ 2.000 bytes, escape de toda pontuação ASCII; o teste hostil por AST do Typst continua verde.
  5. Os bytes do PDF de um documento de referência ficam iguais aos de antes da troca (teste de regressão), ou a diferença é explicada no relatório.
- **Fora do escopo:** formatos novos; mudar o tema `executive-clean`; o worker do PDF.

### T19: Logs estruturados com redação de segredos · Marco 1

- **Status:** ✅ concluída · **Lote 6a** · **Depende de:** nada. · **Commits:** `37e2f85` + `59733bb` (integrados em `db4e9ec` e `3dff339`). `kage_core_cli::logging`: JSON por linha em `<logs_dir>/<app>.AAAA-MM-DD.jsonl` (modo 0600, rotação diária UTC, 14 arquivos), redação campo a campo (`RedactingLayer`), stderr só com `-v`/`RUST_LOG`, cai para stderr se o diretório falhar; nenhum argumento de comando é logado. Deps: `tracing =0.1.44`, `tracing-subscriber =0.3.23`, `regex =1.13.2`. O `kage` passa a depender de `kage-core-cli` (lib). Os testes do `kage` gravam o log num diretório temporário.
- **Área:**
  - `crates/core/kage-core-cli/src/logging.rs` (novo), `src/main.rs` (só a inicialização e as flags de log), `src/lib.rs` (só o `pub mod`), `Cargo.toml`;
  - `apps/cli/src/main.rs` (só a inicialização) e `apps/cli/Cargo.toml`.
- **Exceções:** nenhuma. Não espalhe `tracing::` por outras crates nesta tarefa.
- **Ler:** RFC 06 (logs e segredos); `kage-core-storage/src/paths.rs` (`AppRuntimeDirs.logs_dir`); `kage-core-bus` (`RedactedSecret`); `kage-mod-llm/src/http.rs` (redação já existente).
- **Critérios de aceite:**
  1. `tracing` + `tracing-subscriber` (versões exatas), com saída em arquivo JSON por linha em `AppRuntimeDirs.logs_dir` (rotação diária ou por tamanho, com teto de arquivos) e saída legível no stderr só com `-v`/`RUST_LOG`.
  2. **Redação:** uma camada que troca por `[REDACTED]` padrões de segredo em qualquer campo ou mensagem (cabeçalhos `Authorization`/`x-api-key`/`x-goog-api-key`, `Bearer …`, chaves com prefixos conhecidos como `sk-`, `sk-ant-`, `AIza`, e valores longos de alta entropia em campos chamados `key`/`token`/`secret`/`password`). Testes com cada padrão, mais um teste de ponta a ponta que loga um segredo e lê o arquivo sem achá-lo.
  3. Falha ao abrir o diretório de logs nunca impede o comando de rodar (cai para stderr com aviso).
  4. `kage-core` e `kage` inicializam o log; `kage-core status` continua mostrando o `logs_dir`.
  5. Nenhum log de conteúdo de transcrição ou de áudio por padrão (só ids, tempos e contagens).
- **Fora do escopo:** instrumentar o core inteiro; telemetria remota.

### Lote 5 (aberto em 2026-12-15): fichas

Ordem de integração: **T24, T25, T21, T16, T15**. As tarefas que mexem no core entram primeiro, e a T15 por último, porque depende da `ProviderFailure` da T25. (Na prática, a T25 entrou antes da T24, porque as áreas são separadas.)

**Lote 5 concluído (2026-12-16):** T24 ✅, T25 ✅, T15 ✅, T21 ⏳ CI Linux, T16 ⏳ hardware. Checagens verdes na árvore final (563 testes passaram, 0 falharam, 7 ignorados). Revisores independentes em T24, T25, T21 e T15: nenhum bloqueante; os achados importantes foram corrigidos pelos subagentes antes da integração. **Pendências que o lote deixou:**
- **AGENTS.md §3 × sink lento:** um `AnalysisSink` lento (sem pânico) ainda segura a leitura dos anéis seguintes, porque roda no mesmo thread da ingestão. → **T28**.
- **CLI:** não mostra `CoreEvent::AudioAnalysisDisabled` nem lê `IngestReport.analysis_disabled`.
- **`ProviderFailure`:** a conexão recusada do Ollama local, o 404 de modelo inexistente e os casos `BACKEND_UNAVAILABLE`/`ASSETS_NOT_INSTALLED` do Apple Speech ainda não usam `Unavailable`; 3xx/404 viram `InvalidRequest` e bloqueiam o failover.
- **Router:** o `waiter` padrão do `ResilientRouter` é `std::thread::sleep` dentro de código async; a chave de idempotência não deduplica (a derivada da requisição fica para o consumidor da fila); `RecoveryReport` não conta os jobs que o `doctor` manda para `dead_letter`.
- **Resumos:** `summaries.provider_used` gravado pelo storage continua vazio (`update_summary` não recebe o provedor); consumidor do job `summarize_session` e comando `kage summarize` ainda não existem.
- **Idioma por segmento:** `TranscriptSegment` sem campo de idioma (decisão do mantenedor; proposta `language: Option<String>`).
- **PDF:** o código só-Linux da T21 roda pela 1ª vez no CI; no app desktop, o `RLIMIT_AS` de 1 GiB precisa ser medido com as bibliotecas do Tauri.
- **Flake de tempo real:** `kage-core-audio::tests::dual_track_session_records_aligned_stereo_and_feeds_analysis` (tolerância de ±60 ms) falhou uma vez sob carga em dois worktrees; passou nas reexecuções.

### T24: Anti-perda no `ingest.rs` (AGENTS.md §3) · Marco 0 (robustez)

- **Status:** ✅ concluída · **Lote 5** · **Depende de:** nada. · **Commits:** `860d124` + `6b7bebc` (integrados em `7429b0d` e `e726186`). Revisor independente: sem bloqueantes; 2 ajustes aplicados (o `Drop` do sink que entrou em pânico só roda depois do `recorder.finish()`; flush/fsync também nas voltas ociosas). Latência extra da análise (mock, debug): média 0,9–5,6 ms, máximo 12–36 ms. `IngestReport` ganha `analysis_disabled` e `analysis_delay`; `CoreEvent::AudioAnalysisDisabled`. **Limite:** o sink roda no mesmo thread, então um sink lento (sem pânico) ainda segura a leitura dos anéis seguintes (folga de ~5 s); análise num thread próprio fica como tarefa futura (T28).
- **Área:**
  - `crates/core/kage-core-audio/src/ingest.rs` (código e testes);
  - `crates/core/kage-core-bus/src/lib.rs`: **só** uma variante nova em `CoreEvent` (por exemplo `AudioAnalysisDisabled { session_id, reason }`).
- **Exceções:** nenhuma. `recorder.rs`, `lib.rs` do audio e a CLI não mudam. Se precisar, pare e descreva.
- **Ler:** `AGENTS.md` §3 (texto novo de 2026-12-15); `ingest.rs` inteiro; `recorder.rs` (flush ≤ 1 s, fsync ≤ 5 s); RFC 01 (persistência anti-perda); `kage-core-cli/src/recording.rs` (`SegmentingSink`, só leitura).
- **Critérios de aceite:**
  1. **Disco antes da análise.** Nenhuma amostra chega ao `AnalysisSink` antes que o bloco correspondente tenha sido entregue ao `WavPartRecorder` (`write_interleaved`).
     - No mono, a regra é estrita.
     - No estéreo, a análise pode esperar o alinhador, com um atraso extra limitado a `max_track_lead_ms` (500 ms).
     - Teste com um sink que registra, a cada `on_audio`, quantos frames o gravador já recebeu.
  2. **Pânico isolado.** Um pânico dentro do `AnalysisSink::on_audio` (ou no `Drop` do sink) não derruba a thread de ingestão: a análise é desligada pelo resto da sessão, a gravação continua até o fim e o `.wav.part` fica completo.
     - Publica um `CoreEvent` novo no bus, quando houver bus.
     - O `IngestReport` informa que a análise foi desligada.
     - Teste com um sink que entra em pânico no N-ésimo bloco: o WAV final tem todas as amostras.
  3. A latência extra da análise em operação normal (as duas trilhas fluindo) vai medida no relatório.
  4. O doc do módulo deixa de prometer o que o código não faz.
- **Fora do escopo:** mudar o `recorder.rs`, o VAD, o `SequentialRecognizer` e a CLI.

### T25: Contrato de `DurableJobQueue` + `ProviderFailure::Unavailable` · Marco 2, fatia 1

- **Status:** ✅ concluída · **Lote 5** · **Depende de:** T14 e T17 integradas. · **Commits:** `895718c` + `9719b5a` (integrados em `02a248e` e `47b8a81`). Revisor independente: sem bloqueantes; ajustes aplicados (a varredura para `dead_letter` só atinge jobs dentro da janela do `claim`; contrato compartilhado mais forte; `Unavailable` em todos os candidatos enfileira com `transient_cooldown`; `enqueue` com `id` repetido vira no-op; ordem de empate estável; `limit = 0` devolve vazio; `Spawn PermissionDenied` → `Unavailable`). Trait nova: `claim_due_jobs(domain, limit, now_ms, lease_until_ms)` e `mark_*`/`schedule_retry` com `&JobLease` (fencing por `attempts` + `lease_until_ms`, sem migração), `QueueError::LeaseLost`, `DEFAULT_MAX_ATTEMPTS = 12`. **Exceção documentada:** o `requeue_stale_jobs` do `doctor` manda para `dead_letter` o job de lease vencido sem tentativas, mesmo sem novo dono.
- **Área:**
  - `crates/core/kage-core-router/**`;
  - `crates/core/kage-core-storage/src/router_jobs.rs`;
  - em `crates/core/kage-core-storage/src/session_store.rs`, só `requeue_stale_jobs` e os testes dele;
  - migração nova `core_storage` v4 **só se** for inevitável (aditiva);
  - em `crates/core/kage-core-stt/src/whisper_worker.rs`, só o mapeamento de erro (fatal → `Unavailable`);
  - em `crates/core/kage-worker-stt/tests/provider_integration.rs`, só as asserções desse mapeamento.
- **Exceções:** nenhuma. `pipeline_jobs.rs` não muda. O summarizer e a CLI não mudam: se um `match` fora da área quebrar, pare.
- **Ler:** RFC 02 §6.2–§6.6 e §7.1; RFC 07 §3.3 (DDL de `router_jobs`); `router_jobs.rs` (doc do módulo lista as limitações); `queue.rs`; `resilient.rs`; ficha e pendências da T14 e da T17 neste arquivo.
- **Critérios de aceite:**
  1. **`claim_due_jobs`** recebe `now_ms` (limite de vencimento) separado do prazo do lease. Os testes de contrato compartilhados (memória × SQLite) cobrem o caso em que os dois diferem.
  2. **Fencing de posse.** `mark_completed`, `schedule_retry` e `mark_dead_letter` só têm efeito se o chamador ainda detém o lease que recebeu no `claim`. A identidade do lease pode ser o próprio `lease_until_ms` + `attempts`, ou um token, à escolha da tarefa, sem migração se possível.
     - Um dono antigo cujo lease venceu e foi reivindicado por outro recebe um erro próprio (`QueueError::LeaseLost` ou equivalente) e não altera o job.
     - Teste nas duas implementações.
  3. **Chave de idempotência.** A chave do `ResilientRouter` não colide: dois jobs criados no mesmo milissegundo têm chaves diferentes (teste com relógio fixo).
  4. **Teto de tentativas.**
     - `requeue_stale_jobs` respeita `attempts`/`max_attempts`: um job sem tentativas restantes vai para `dead_letter`, não para `pending` (teste da sequência `claim_due_jobs` → `requeue_stale_jobs` descrita nas pendências do lote 4).
     - Um único `max_attempts` padrão para o `router_jobs`, documentado: hoje o router usa 5 e o SQL padrão é 12.
  5. **`ProviderFailure::Unavailable(String)`**, para provedor local ausente ou morto (worker que não sobe, modelo faltando).
     - Faz failover imediato para o próximo candidato, sem retry no mesmo provedor.
     - Conta como falha comum no circuit breaker, sem o bloqueio longo de `Auth`.
     - A falha fatal do worker Whisper passa a usar essa variante.
     - Testes no router e no mapeamento do `whisper_worker.rs`.
  6. Nenhum `match` exaustivo sobre `ProviderFailure` fora do router quebra (hoje não há; confira com `grep`).
- **Fora do escopo:** consumidor da fila (quem chama `claim_due_jobs` em produção), API de reprocesso de `dead_letter`, `pipeline_jobs`.

### T21: Motor PDF num worker encerrável · Marco 2, fatia 3 (RFC 07 risco #7)

- **Status:** ✅ concluída · **Código só-Linux compilado e testado no CI 2026-12-18** (run 50289365775). · **Lote 5** · **Depende de:** T04 e T13 integradas. · **Commits:** `6baea7e` + `446c5bb` (integrados em `09d4f0d` e `c477116`). Revisor independente: sem bloqueantes; ajustes aplicados (vigia do pai sem corrida + `PR_SET_PDEATHSIG` no Linux; estouro de memória no Linux reconhecido também por `SIGABRT`/pânico de alocação; tetos do protocolo nos dois lados; `rlim_t` sem assumir 64 bits). Um processo por documento; padrões 30 s e 1 GiB. macOS: `proc_pid_rusage` a cada 50 ms (limite não rígido); Linux: `setrlimit(RLIMIT_AS)` + `MALLOC_ARENA_MAX=2`; todos os Unix: `RLIMIT_CORE=0`. Benchmark em `--release` pelo worker: mediana 37–38 ms (meta < 300 ms). `kage convert --to pdf` usa o worker (`kage __pdf-worker`). **O código só-Linux nunca foi compilado aqui**: o job `linux` do CI é o primeiro teste.
- **Área:**
  - `crates/modules/kage-mod-converter/src/pdf/**` (por exemplo `pdf/worker.rs` e `pdf/isolated.rs`, novos);
  - `crates/modules/kage-mod-converter/src/bin/kage-pdf-worker.rs` (novo);
  - `crates/modules/kage-mod-converter/tests/pdf_worker*.rs` (novos);
  - `crates/modules/kage-mod-converter/Cargo.toml`;
  - `crates/modules/kage-mod-converter/src/lib.rs`: dependências, `pub mod`, configuração do `RustDocumentConverter` e o braço `PdfTypst`;
  - `crates/modules/kage-mod-converter/src/typst_emit.rs`: só o ponto que chama `render_pdf`;
  - `apps/cli/**`.
- **Exceções:** nenhuma. `ir.rs`, `markdown.rs`, `docx.rs` e `typst_emit/rich.rs` não mudam (a T27 vem depois).
- **Ler:** `src/pdf/mod.rs` ("Limites conhecidos"); RFC 07 risco #7 e §6.1.1 (linhas da T04 e da T13); RFC 04 §3.3.2; ADR-0006 (isolamento em workers); `kage-worker-stt` (padrão de worker da T17: quadro com tamanho, dup do stdout, encerramento); `apps/cli/src`.
- **Critérios de aceite:**
  1. **Worker.** Um ponto de entrada de biblioteca (por exemplo `pdf::worker::serve(stdin, stdout)`) compila um pedido (fonte Typst + inputs + arquivos) e devolve o PDF ou o erro, com um protocolo enquadrado e teto de tamanho.
     - O binário `kage-pdf-worker` da crate só chama essa função.
     - O `kage` (`apps/cli`) a expõe num subcomando oculto (por exemplo `kage __pdf-worker`) e reexecuta o próprio `current_exe()`, para não depender de um segundo binário ao lado.
  2. **Isolamento.** `render_pdf_isolated(source, inputs, &PdfWorkerConfig)` roda o worker num processo filho, com:
     - **timeout** (padrão 30 s, configurável), estourado → mata o filho (SIGKILL) e devolve um erro próprio;
     - **limite de memória** (padrão 1 GiB, configurável): no Linux, `setrlimit(RLIMIT_AS)`; no macOS, onde `RLIMIT_AS` não vale, o pai mede o RSS do filho periodicamente e o mata acima do limite. O relatório diz o mecanismo e o intervalo de medição;
     - falha, pânico ou morte do worker nunca derrubam o chamador (erro próprio);
     - `comemo::evict` depois de cada compilação, se o processo for reaproveitado; se for um processo por documento, o relatório justifica.
  3. **Testes** com o binário `CARGO_BIN_EXE_kage-pdf-worker`:
     - documento normal → `%PDF-`, mesmos bytes que o caminho em processo;
     - documento que demora (laço longo) → erro de timeout em ~timeout, filho morto (sem processo órfão);
     - documento que aloca muito → erro de memória;
     - worker inexistente → erro claro.
  4. **`kage convert --to pdf` usa o caminho isolado por padrão.** O caminho em processo continua disponível na biblioteca, para testes e benchmarks.
  5. **Benchmark** `#[ignore]` em `--release`: o mesmo Markdown de ~5 páginas da T13, pelo worker, com o número no relatório (meta < 300 ms).
  6. Dependências novas com versão exata (por exemplo `libc =0.2.191`, a mesma do grafo).
- **Fora do escopo:** promover o `RichDoc` ao IR (T27); fila de PDFs; Windows (só `cfg` que compile).

### T16: Idioma por canal + "bleed gate" · Marco 1 (qualidade da transcrição)

- **Status:** ⏳ hardware · **Hardware 2026-12-18:** `--lang-remote` ok (backend por canal); o bleed gate rodou (0 descartes) mas ainda falta o teste de eco sem fone (§2n), e ao vivo ele compara janelas deslocadas quando a trilha do sistema começa atrasada (T31). · **Lote 5** · **Depende de:** T01 integrada. · **Commit:** `f82888e` (integrado em `825d7dd`). Sem revisor independente (só CLI, tudo coberto por testes sintéticos). Bleed gate em `kage-core-cli/src/bleed.rs`: RMS em janelas de 40 ms, referência = máximo do sistema em −300/+80 ms, razão 0,25, fala passa com 240 ms de voz própria; ligado por padrão no `record` dual-track e no `transcribe` estéreo (`--no-bleed-gate`, `--bleed-ratio`). **Desvio:** o `TranscriptSegment` não tem campo de idioma, então o idioma por canal vale no reconhecedor e o `language_hint` fica na sessão (campo por segmento = decisão do mantenedor). Corrigido de passagem: `transcribe --channel mic` com arquivo mono.
- **Área:**
  - `crates/core/kage-core-cli/src/{main.rs, record.rs, recording.rs, live.rs, transcribe.rs, transcription.rs}`;
  - `crates/core/kage-core-cli/src/bleed.rs` (novo) e o `pub mod`/`mod` no `lib.rs` da CLI;
  - `crates/core/kage-core-cli/examples/live_probe.rs`, se a assinatura mudar.
- **Exceções:** nenhuma. `kage-core-audio`, `kage-core-stt` e o bus não mudam (a T24 está no `ingest.rs`).
- **Ler:** RFC 02, item "Mitigação de Bleed" (perto da linha 432); `validation-and-improvements.md` §RFC 02 (fórmula `mic_rms / system_rms < 0.25` e o problema da assinatura); `marcos-0-4.md`, linha "Vazamento acústico sem fone"; `recording.rs` (`SegmentingSink`, `SequentialRecognizer`); `live.rs` (`apple_sequential`).
- **Critérios de aceite:**
  1. **Idioma por canal.** `record` e `transcribe` aceitam `--lang` (Você/mic) e `--lang-remote` (Remoto/sistema; padrão = `--lang`).
     - Cada canal usa o próprio locale no reconhecedor.
     - `ensure_speech_ready` checa os dois.
     - O `language_hint` dos segmentos reflete o canal.
     - Testes de parsing do `clap` e da escolha do locale por canal (sem Apple Speech real).
  2. **Bleed gate.** Uma fala do mic é descartada (não vai ao reconhecedor e não vira segmento "Você") quando, durante ela, o sistema estava ativo e a razão de energia `mic_rms / system_rms` ficou abaixo de um limiar (padrão 0,25, configurável).
     - A lógica fica em `bleed.rs`, pura e testável, com janelas e relógio de stream.
     - Fala simultânea real (mic alto com o sistema ativo) passa.
     - Testes com sinais sintéticos: eco atenuado é descartado, voz própria passa, silêncio do sistema passa.
  3. Flag `--no-bleed-gate` para desligar; no `--mic-only` o gate não roda.
  4. O resumo do `record` (stderr/`--json`) informa quantas falas o gate descartou.
  5. Roteiro de hardware no relatório (sem `#`): gravar sem fone com vídeo tocando e falar por cima; comparar com `--no-bleed-gate`.
- **Fora do escopo:** cancelamento de eco (AEC), diarização, Whisper na CLI (T23), mudar o `ingest.rs`.

### T15: Clientes LLM BYOK (`kage-mod-llm`) + resumo persistido · Marco 2, fatia 2

- **Status:** ✅ concluída (teste com chave real opcional, `#[ignore]`) · **Lote 5** · **Depende de:** T06, T07 e T11 integradas. · **Commits:** `7dc3931` + `d832799` (integrados em `ec6e820` e `8808428`). Revisor independente: sem bloqueantes; ajustes aplicados (chave só por `https` fora do loopback; modelos `*-cloud` do Ollama são `CloudApi`; redação testada nos erros do `serde`; `base_url` sem query/fragmento; falha do cofre → `Auth`; `Zeroizing` + `trim()` da chave; `durable = false` no adaptador; provedor que respondeu vai ao frontmatter). Deps: `reqwest =0.12.28` (`rustls-tls`) e `zeroize =1.9.2`, ambos já no grafo. **Desvio:** o router roteia `ChatRequest`/`ChatResponse` (por chamada do map-reduce), não `SummaryRequest` (RFC 02 §7.4).
- **Área:**
  - `crates/modules/kage-mod-llm/**` (nova);
  - `crates/modules/kage-mod-summarizer/**`;
  - no `Cargo.toml` da raiz, só a linha `"crates/modules/kage-mod-llm"` em `members`.
- **Exceções:** nenhuma. O core não muda. A `ProviderFailure` ganha a variante `Unavailable` na T25, em paralelo: não faça `match` exaustivo sobre ela (use `_`).
- **Ler:** RFC 02 §6.2–§6.6 (router e failover) e §7.4; RFC 04 §3.2.1–§3.2.3; RFC 06 (cofre e BYOK); `kage-core-bus` (`SecretVault`, `SecretKey::LlmApiKey`, `RedactedSecret`); `kage-core-router/src/resilient.rs` (`RoutedProvider`, `ResilientRouter::execute`, `ProviderFailure::from_http_status`); `kage-core-storage/src/session_store.rs` (`SessionStore::update_summary`, só leitura); `kage-mod-summarizer/src/llm.rs`.
- **Critérios de aceite:**
  1. **Crate `kage-mod-llm`** (anel externo), com clientes HTTP (`reqwest` com `rustls`, versão exata) para Anthropic (Messages API), OpenAI (Chat Completions), Gemini (`generateContent`) e Ollama (`/api/chat`, local).
     - URL base e modelo são configuração obrigatória, sem modelo padrão embutido.
     - Cada cliente implementa `RoutedProvider` do router para um pedido de chat: Ollama com `locality` local e os demais com `CloudApi`, então `AirGappedLocalOnly` só deixa o Ollama.
  2. **Segredos.** A chave vem do `SecretVault` (`SecretKey::LlmApiKey("<provedor>")`) a cada chamada.
     - Nunca aparece em `Debug`, erro nem log.
     - Teste que formata o erro de uma chamada com chave e não acha o valor.
     - Cofre sem a chave → `ProviderFailure::Auth`.
  3. **Erros HTTP** passam por `ProviderFailure::from_http_status`: 429 com `Retry-After`, 401/403 e 5xx.
     - Tudo testado contra um servidor HTTP local no próprio teste, sem rede real.
     - Uma resposta malformada vira erro, sem pânico.
  4. **Adaptador.** O summarizer ganha um `LlmClient` que chama o `ResilientRouter` com a cadeia de clientes (failover Anthropic → OpenAI, por exemplo, testado com o servidor local). O `kage-mod-llm` **não** depende do summarizer.
  5. **Persistência.** Uma função do summarizer (por exemplo `summarize_and_persist(engine, store: &dyn SessionStore, request)`) gera o resumo e grava com `update_summary(session_id, markdown, template_id)`.
     - Teste com `SqliteSessionStore` num diretório temporário: `summary.md` no disco e `search` achando um termo do resumo.
     - Falha do LLM não grava nada.
  6. `cargo tree -p kage-core-cli` continua sem `reqwest` vindo do `kage-mod-llm` (`verify-boundaries`).
- **Fora do escopo:** o consumidor do job `summarize_session` da outbox (precisa de uma API de leitura de sessão no storage; tarefa futura); comando `kage summarize`; streaming de tokens; cofre real nos testes (use um cofre em memória).

### T13: Emissor `DocumentIr` → Typst + DOCX + `kage convert` · Marco 2, fatia 3

- **Status:** ✅ concluída · **Lote 4** · **Depende de:** T03 e T04 integradas. · **Commit:** `fbe6e49` (integrado em `3130b37`). Revisor independente: sem bloqueantes; 4 ajustes aplicados (rodapé que amplificava a saída, URL longa que derrubava o PDF, teste hostil por AST do Typst, saída do `kage convert` sem corrida). Benchmark em `--release` (6 páginas): 1ª chamada 62 ms, mediana 20,6 ms (< 200 ms). `docx-rs =0.4.22` (MIT). **Desvio:** o `DocumentIr` é achatado, então o emissor usa um `RichDoc` próprio (`typst_emit/rich.rs`); promovê-lo ao `ir.rs` fica como pendência. Orçamento global: 2 milhões de nós e 64 MiB; aninhamento máximo 16. Binário `kage` criado em `apps/cli` (pacote `kage-cli`).
- **Área:**
  - `crates/modules/kage-mod-converter/src/typst_emit.rs` e `src/docx.rs` (novos), mais `tests/emit_*.rs` e `tests/docx_*.rs`;
  - `crates/modules/kage-mod-converter/Cargo.toml` e `src/lib.rs`: só as dependências, os `pub mod` e o `match` de `RustDocumentConverter` para `PdfTypst` e `Docx`;
  - `apps/cli/**` (novo): binário `kage`, com o subcomando `convert`.
- **Exceções:** no `Cargo.toml` da raiz, só a linha `"apps/cli"` em `members`. `src/pdf/**` não muda; se faltar algo nele, pare e descreva.
- **Ler:** RFC 04 §3.3.1–§3.3.4 e §3.5.2-B; RFC 07 risco #7 e §6.1.1 (limites do Typst); ADR-0004 e ADR-0007; `src/pdf/mod.rs` ("Limites conhecidos"); `src/ir.rs`.
- **Critérios de aceite:**
  1. O emissor transforma um `DocumentIr` em fonte Typst **só com texto escapado**: nenhum conteúdo do usuário vira código Typst. Teste com um Markdown hostil (`#read("/etc/passwd")`, `#import`, `#plugin(...)`, `$`, `*`, `_`, `<`, `@`, crases e `\`) que compila em PDF e mostra o texto **literal**, sem executar nada.
  2. Cobertura do IR: títulos, parágrafos, ênfase/negrito/código, listas (ordenadas, não ordenadas, de tarefas), tabelas, citações, blocos de código, links, linha horizontal, notas de rodapé. Cada elemento tem um teste que prova que ele aparece no PDF (texto extraído ou estrutura da fonte Typst).
  3. `RustDocumentConverter` passa a suportar `PdfTypst`, usando `render_pdf` com o tema `executive-clean`; a saída começa com `%PDF-` e é determinística (a data vem do `inputs`).
  4. DOCX com `docx-rs`: mesmo cobertura do IR; o arquivo abre como ZIP válido, com `word/document.xml` contendo o texto (teste que lê o ZIP). Sem rede, sem LibreOffice.
  5. `TargetFormat::Docx` deixa de devolver `NotSupported`; os testes antigos de `NotSupported` são **atualizados**, não removidos.
  6. `apps/cli` (binário `kage`, `clap`): `kage convert <entrada.md|transcript.json> --to <pdf|docx|html|txt|srt|vtt> [-o <saída>] [--template <nome>]`. Sem `-o`, usa o nome da entrada com a extensão nova, sem sobrescrever sem `--force`. Erros claros e código de saída ≠ 0. Teste de integração (`assert_cmd`-like com `std::process::Command` sobre o binário do `CARGO_BIN_EXE_kage`) para pdf, docx, html, srt.
  7. `apps/cli` depende só de `clap`, `kage-mod-converter` e `serde_json`/`thiserror` se precisar; **não** depende de `kage-core-storage` neste lote (os comandos que leem sessões vêm depois).
  8. Benchmark em `--release` (teste `#[ignore]` com o motivo escrito): PDF de um Markdown de ~5 páginas em < 200 ms.
  9. `docx-rs` entra com versão exata e o relatório diz a licença e a versão; `cargo tree -p kage-core-cli` continua sem `typst`/`docx-rs` (`verify-boundaries`).
- **Fora do escopo:** timeout, limite de memória e worker do PDF (T21); `kage summarize`, `schedule` e os demais subcomandos; ler sessões do storage.

### T14: `SqliteRouterJobQueue` + `ArtifactHashStore` em SQLite · Marco 2, fatias 1 e 4

- **Status:** ✅ concluída · **Lote 4** · **Depende de:** T05, T06 e T08 integradas. Decisão (a) do mantenedor: a trait vai para o core. · **Commits:** `02171ad` + `2141556` (integrados em `0e156b9` e `a264fa1`). Revisor independente: sem bloqueantes; 2 ajustes aplicados (`write_blocking` sem pânico em runtime async; lease vencido com tentativas esgotadas vai a `dead_letter`). Migração `core_storage` v3 (`export_artifact_hashes`, **sem** FK para `export_jobs`, que ainda não existe). **Limitações conhecidas (não implementadas):** o `lease_until_ms` do `claim_due_jobs` tem duplo uso; `mark_*`/`schedule_retry` sem fencing de posse; a chave `exec-{now_ms}` do router pode colidir no mesmo milissegundo.
- **Área:**
  - `crates/core/kage-core-bus/src/` (arquivo novo `artifact_store.rs`, mais `pub mod`/`pub use` no `lib.rs`);
  - `crates/core/kage-core-storage/**`, **exceto** `src/vault/**` e `src/pipeline_jobs.rs` (só leitura);
  - `crates/modules/kage-mod-scheduler/src/hash_store.rs`, `src/error.rs` e as linhas de `use`/`Cargo.toml` que a troca exigir.
- **Exceções:** nenhuma além da área. Se o `lib.rs` do scheduler precisar de mais que reexports, pare.
- **Ler:** RFC 07 §1 (linha do storage), §1.2.1, §3.3 (DDL de `router_jobs` e `export_artifact_hashes`); RFC 04 §3.4.3; RFC 08 §4.4; ADR-0005; `kage-core-router/src/queue.rs`; `kage-core-storage/src/pipeline_jobs.rs` e `migrations.rs`.
- **Critérios de aceite:**
  1. **A trait sobe para o core.** `ArtifactHashStore`, `ArtifactKey`, `ArtifactRecord` e um erro próprio (`ArtifactStoreError`) passam a viver em `kage-core-bus`, sem dependência nova. O scheduler reexporta os nomes antigos (`kage_mod_scheduler::ArtifactHashStore` etc.) e converte o erro para `SchedulerError`; `InMemoryArtifactHashStore` continua no scheduler e continua passando nos testes atuais, sem enfraquecê-los.
  2. **`SqliteArtifactHashStore`** em `kage-core-storage`, com migração nova (versão seguinte à última) que cria `export_artifact_hashes` conforme o DDL da RFC 07 §3.3, chave primária `(job_id, session_id, artifact_kind, destination_fingerprint)`. `upsert` substitui; `get` lê; sobrevive a fechar e reabrir o banco (teste). A migração é idempotente e o teste existente de contagem de tabelas é atualizado com o motivo.
  3. **`SqliteRouterJobQueue`**: `impl DurableJobQueue` sobre a tabela `router_jobs` (colunas já prontas na T06), com:
     - `claim_due_jobs` atômico (dois `claim` concorrentes nunca devolvem o mesmo job; teste com threads/tasks);
     - lease: job `InProgress` com lease vencido volta a ser reivindicável;
     - `schedule_retry`, `mark_completed` e `mark_dead_letter` com as mesmas semânticas do `InMemoryJobQueue`;
     - um teste de **contrato compartilhado** (mesma função de teste rodando contra `InMemoryJobQueue` e `SqliteRouterJobQueue`);
     - persistência: um job enfileirado sobrevive a reabrir o banco.
  4. O storage ganha a dependência `kage-core-router` (consta da tabela da RFC 07 §1). `verify-boundaries` continua OK: `rusqlite` só no storage, nenhum `kage-mod-*` no core, `kage-core-router` sem SQLite.
  5. O scheduler continua sem `rusqlite` e sem depender do storage por causa desta tarefa; quem injeta o `SqliteArtifactHashStore` é o chamador (o motor, na onda 3).
  6. Documentação curta no `lib.rs` do storage dizendo onde cada fila vive e quem a implementa.
- **Fora do escopo:** o loop do scheduler e o motor de workflows (onda 3); as tabelas `export_jobs`/`export_runs`/`workflows`; mudar o contrato de `DurableJobQueue` (se for inevitável, pare e peça decisão).

### T17: `kage-worker-stt` com Whisper isolado · Marco 1, fatia 3

- **Status:** ✅ concluída · **Validada em hardware 2026-12-18:** `whisper-metal` compilou e transcreveu pela CLI (§2r). · **Lote 4** · **Depende de:** T02 integrada. Catálogo: SHA-256 oficial decidido (ver acima). · **Commits:** `19fffbd` + `b8a6a2d` (integrados em `4a57e1e` e `9bff4df`). Revisor independente: sem bloqueantes; 3 ajustes aplicados (falha fatal do worker vira `Transient`, não `Auth`; prazo do pedido proporcional à duração do áudio; teste de ociosidade estável). **A feature `whisper` NÃO foi compilada** (sem `cmake`): o `WhisperEngine` foi conferido à mão contra o código do `whisper-rs` 0.16.0, mas nunca passou por type-check. Roteiro: [`como-testar.md` §2k](como-testar.md). **Pendências:** crate `kage-worker-protocol` para desfazer o ciclo `kage-core-stt` ↔ `kage-worker-stt`; mover `whisper.rs` para o binário (o `whisper-rs` vazaria com `--all-features`); variante `Unavailable` no `ProviderFailure`; `InvalidRequest` bloqueia o failover; cópias de até 64 MiB do PCM; reusar o `WhisperState`.
- **Área:**
  - `crates/core/kage-worker-stt/**` (crate nova: biblioteca com o protocolo e o binário `kage-worker-stt`);
  - `crates/core/kage-core-stt/src/whisper_worker.rs` (novo: o **cliente** que sobe o worker e implementa `SttProvider`), mais `pub mod` no `lib.rs` e dependências no `Cargo.toml` da crate;
  - `crates/core/kage-core-stt/src/models.rs`: só as duas entradas novas do catálogo.
- **Exceções:** no `Cargo.toml` da raiz, só a linha `"crates/core/kage-worker-stt"` em `members`. **Não** mexa em `kage-core-cli` (a ligação com a CLI é a T23).
- **Ler:** RFC 07 §1 (linhas `kage-core-stt` e `kage-worker-stt`), risco #3 e o Marco 1 (`idle_shutdown_secs`); ADR-0006; RFC 02 §4 e §7.2; `kage-core-stt/src/{lib,models,sequential}.rs` e `models/download.rs`.
- **Critérios de aceite:**
  1. **Protocolo IPC binário** por `stdin`/`stdout` (zero portas TCP): quadros com prefixo de tamanho (`u32` LE) e tipo (`u8`); mensagens `Init { model_path, language }`, `Transcribe { request_id, sample_rate_hz, pcm_f32 }`, `Result { request_id, segments }`, `Error { request_id, message }`, `Shutdown` e `Ping/Pong`. Testes de ida e volta, de quadro truncado, de tamanho acima do teto (rejeitado sem alocar) e de tipo desconhecido. Os logs do worker vão para `stderr`, nunca para `stdout`.
  2. O motor fica atrás de uma trait (`SttEngine`) no worker. O `WhisperEngine` (`whisper-rs`) fica atrás da feature **`whisper`, desligada por padrão**, porque o `whisper-rs` precisa de `cmake` e compila o whisper.cpp (o `cmake` **não está instalado** neste Mac). Sem a feature, o worker compila e passa nos testes com um `FakeEngine` determinístico. Com a feature, o `WhisperEngine` usa Metal/CoreML quando disponível (flags documentadas no `Cargo.toml`).
  3. **`idle_shutdown_secs`:** o worker encerra sozinho depois de N segundos sem pedido e devolve a RAM; o cliente sobe outro sob demanda no pedido seguinte, de forma transparente. Teste com o `FakeEngine` e um tempo curto: o processo sai (`Child::try_wait`) e o pedido seguinte funciona.
  4. **`WhisperWorkerProvider`** (em `kage-core-stt`) implementa `SttProvider` (`id = "whisper-worker"`, `OnDeviceLocalModel`): sobe o processo, envia `Init`, serializa os pedidos (um por vez), tem timeout por pedido, **mata o filho** (SIGTERM e depois SIGKILL) no `Drop` e quando o timeout estoura, e converte falhas em `ProviderFailure` tipado (retentável × fatal) para o `ResilientRouter`. Testes de integração usam o binário `kage-worker-stt` compilado com o `FakeEngine` (`CARGO_BIN_EXE_…`): ciclo spawn → inferência → ocioso → encerrado, worker que morre no meio, worker travado (timeout), resposta corrompida.
  5. **Catálogo:** entradas `whisper-large-v3-turbo-q5_0` e `whisper-tiny` com os SHA-256 e tamanhos de "Decisões do mantenedor" (acima), URL `resolve/main`, licença MIT, `min_ram_mb` coerente. Teste que confere que o catálogo tem os dois e que um `ModelCatalogEntry` sem SHA é recusado para Whisper. **Não baixe nada** (sem rede).
  6. A feature `whisper` é compilada **só se o `cmake` existir**; o relatório diz se foi possível. Se não foi, a tarefa termina como ⏳ e o roteiro de hardware traz `brew install cmake`, `cargo build -p kage-worker-stt --features whisper` e um teste `#[ignore]` (`whisper_real_transcreve_fixture`) que usa `KAGE_WHISPER_MODEL` apontando para o `whisper-tiny` baixado por `kage-core models download whisper-tiny`.
  7. `verify-boundaries` OK: o worker não depende de `kage-core-storage`, Tauri ou módulos; `whisper-rs` não aparece na árvore de nenhuma outra crate.
- **Fora do escopo:** ligar à CLI (T23); Parakeet/`sherpa-rs`; tradução; diarização; sessões paralelas.

### T20: CI mínimo (Linux) e diagramas de arquitetura · Marco 1 (empacotamento) / documentação

- **Status:** ✅ concluída · **CI verde em 2026-12-18** (run 50289365775, depois da T30). · **Lote 4** · **Depende de:** nada. · **Commit:** `d971857` (integrado em `3b31d09`). Nenhum linter de Actions estava instalado e não havia alvo Linux para `cargo check`: o workflow só foi validado como YAML. Ações usadas: `actions/checkout@v4` e `actions/cache@v4` (tag major, não SHA). Diagramas atualizados depois da T13/T14/T17. Roteiro: [`como-testar.md` §2l](como-testar.md).
- **Área:** `.github/workflows/**` (novo) e `docs/architecture/diagrams/**` (novo). **Nenhum código Rust ou Swift.**
- **Exceções:** nenhuma. Se o CI exigir mudar `Cargo.toml`, `cfg` ou código para compilar em Linux, **não mude**: descreva no relatório o que quebra e onde.
- **Ler:** `.agents/references/github-actions-ci-cd-best-practices.instructions.md`; RFC 07 §2 (fronteiras) e a seção de CI/empacotamento (procure `ci-release`); ADR-0001 e ADR-0004; `scripts/verify-boundaries.sh`; `AGENTS.md` §2 e §3.
- **Critérios de aceite:**
  1. `.github/workflows/ci.yml`, em `push` e `pull_request`, com `permissions: contents: read`, `concurrency` que cancela execuções antigas, `timeout-minutes`, cache de Cargo e:
     - job **linux**: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --locked`, `./scripts/verify-boundaries.sh`; **sem Swift** e sem `macos-live`;
     - job **macos** (separado): `swift build --package-path native/macos-bridge` e `cargo clippy -p kage-core-cli --features macos-live --all-targets -- -D warnings`.
  2. As ações vêm fixadas por versão estável e o relatório lista cada uma. Nenhum segredo, nenhum `pull_request_target`, nenhum passo que envie o código a serviço externo.
  3. O workflow passa num linter de YAML/Actions se houver um instalado (por exemplo `actionlint`); se não houver, o relatório diz que **não foi validado**. A tarefa termina como ⏳ ("o CI só roda de verdade depois do push do mantenedor") com o roteiro: após o push, abrir a aba Actions e conferir os dois jobs.
  4. O relatório lista **o que provavelmente quebra no Linux** (dependências só de macOS, `cfg`, `-sys` crates) a partir de `cargo tree`/leitura do código, sem alterar nada.
  5. `docs/architecture/diagrams/` com 3 diagramas em Mermaid dentro de `.md` e um `README.md` índice: (a) anéis e dependências entre as crates, **conferidos contra os `Cargo.toml` reais**; (b) fluxo anti-perda do áudio (captura → disco → FLAC → STT → storage), conferido contra `kage-core-audio`/`recording.rs`; (c) fila de jobs (`pipeline_jobs` e `router_jobs`, outbox, retry, dead-letter), conferido contra o storage e o router. Cada diagrama cita os arquivos de onde saiu.
  6. Nenhum diagrama afirma algo que o código não faça; o que está só na RFC (ainda não implementado) aparece marcado como **planejado**.
- **Fora do escopo:** release/notarização (`ci-release.yml`), Windows, publicar artefatos, qualquer mudança de código.



## Concluídas


| ID  | Tarefa                                                                                    | Commit                                         |
| --- | ----------------------------------------------------------------------------------------- | ---------------------------------------------- |
| —   | Marco 0, fatias 1–3; fatia 4: `record`, fila "ao vivo quando livre", recuperação de crash | ver o diário no [`MEMORY.md`](../../MEMORY.md) |
