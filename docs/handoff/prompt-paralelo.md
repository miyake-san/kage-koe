# Prompts da onda 1: 3 lotes de 4 subagentes

> **Como usar:** rode **um lote por vez**, cada um numa sessão nova do Claude Code, na raiz do repositório, na branch atual registrada em [`MEMORY.md`](../../MEMORY.md), com a árvore limpa. Copie **só** o bloco do lote (entre os `text`) e cole como uma única mensagem.
>
> **Entre um lote e o outro:**
> 1. Espere o orquestrador terminar e trazer o roteiro de hardware.
> 2. Rode o roteiro no seu terminal e cole a saída de volta para mim (ou para o orquestrador).
> 3. Só então comece o lote seguinte, que parte do resultado já integrado do anterior.
>
> **Regras comuns** (preparação, disparo, integração, salvaguardas, fechamento): [`prompts/protocolo-orquestrador.md`](prompts/protocolo-orquestrador.md). **Texto que cada subagente recebe:** [`prompts/briefing-subagente.md`](prompts/briefing-subagente.md). Os prompts abaixo só dizem o que é específico do lote.

## Por que esta divisão

Dentro de um lote, **nenhuma tarefa edita o mesmo arquivo que outra**. As quatro duplas que conflitariam ficam em lotes diferentes:

| Conflito | Tarefas | Resolvido porque |
|---|---|---|
| `kage-core-cli/src/main.rs` | T01 e T02 | T01 no lote 1, T02 no lote 2 |
| `Cargo.toml`/`lib.rs` do conversor | T03 e T04 | T03 no lote 2, T04 no lote 3 |
| `Cargo.toml`/`lib.rs` do storage | T06 e T11 | T06 no lote 1, T11 no lote 2 |
| `kage-core-stt` (`Cargo.toml`, `lib.rs`, `apple.rs`) | T02 e T10 | T02 no lote 2, T10 no lote 3 |

Além disso, a **T12** (RFC 08) fica no lote 1 para que a **T08** (agendador), no lote 3, já leia o formato de workflows decidido.

| Lote | Tarefas | Foco | Ordem de integração |
|---|---|---|---|
| **1** | T01 `transcribe` · T06 storage v2 + busca < 1 ms · T05 router · T12 RFC 08 | Fecha o código do Marco 0 (com T02) e a base do Marco 2 | T06, T05, T01, T12 |
| **2** | T02 `ModelManager`/`models` · T03 conversor HTML/TXT/SRT/VTT · T07 summarizer · T11 cofre de segredos | Fecha o código do Marco 0; resto do Marco 2 | T11, T02, T03, T07 |
| **3** | T04 motor PDF Typst · T08 agendador · T09 calendário · T10 `SpeechAnalyzer` | Marco 1 (Speech), Marco 2 e Marco 3 | T04, T08, T09, T10 |

---

## Lote 1 (T01, T06, T05, T12)

````text
Você é o ORQUESTRADOR do LOTE 1 da onda 1 do kage-koe. Tarefas: T01, T06, T05 e T12 de docs/handoff/tarefas.md, um subagente por tarefa, cada um em um git worktree isolado. Responda e escreva os documentos em português (pt-BR).

Siga integralmente docs/handoff/prompts/protocolo-orquestrador.md (leitura obrigatória, regras, preparação, disparo, integração, salvaguardas, fechamento, parada e resposta final) com N = 1. Cada subagente recebe o texto de docs/handoff/prompts/briefing-subagente.md.

Específico do lote 1:
- Pré-condição do passo 2.3: este é o primeiro lote, então não há lote anterior. Parta do HEAD atual.
- Subagentes: T01 (transcribe), T06 (storage v2 e busca), T05 (router), T12 (RFC 08). Use .agents/skills/lang-rust nas três primeiras e .agents/skills/create-rfc na T12.
- Ordem de integração: T06, T05, T01, T12.
- Tarefas críticas, com subagente revisor antes de integrar: T06 (migração e outbox) e T01 (CLI e sessão sem lixo).
- Atenção especial na integração:
  - T06: confira o número do benchmark de busca (mediana < 1 ms em --release, 1.000 sessões x 50 segmentos). Esse número fecha um item do DoD do Marco 0.
  - T01: o roteiro de hardware vira a seção 2g de docs/handoff/como-testar.md.
- Na consolidação (passo 6), além do protocolo: adicione em docs/rfcs/README.md e na RFC 07 §6.1.2 um link para docs/rfcs/08-workflows.md, e atualize a tabela do Marco 0 em definition-of-done.md §5 (T01 e o benchmark da T06).
- Roteiro de hardware esperado na resposta final: a T01 (transcrever o audio.flac de uma sessão real e comparar com o transcript.txt dela).
````

---

## Lote 2 (T02, T03, T07, T11)

````text
Você é o ORQUESTRADOR do LOTE 2 da onda 1 do kage-koe. Tarefas: T02, T03, T07 e T11 de docs/handoff/tarefas.md, um subagente por tarefa, cada um em um git worktree isolado. Responda e escreva os documentos em português (pt-BR).

Siga integralmente docs/handoff/prompts/protocolo-orquestrador.md (leitura obrigatória, regras, preparação, disparo, integração, salvaguardas, fechamento, parada e resposta final) com N = 2. Cada subagente recebe o texto de docs/handoff/prompts/briefing-subagente.md.

Específico do lote 2:
- Pré-condição (passo 2.3): o LOTE 1 precisa estar integrado. Confira que T01, T06, T05 e T12 estão em ✅ ou ⏳ em docs/handoff/tarefas.md e que existem em git log (T01 em kage-core-cli, T06 em kage-core-storage, docs/rfcs/08-workflows.md). Se não, pare e avise.
- Subagentes: T02 (ModelManager e models), T03 (conversor HTML/TXT/SRT/VTT), T07 (summarizer), T11 (SecretVault). Use .agents/skills/lang-rust em todas.
- Ordem de integração: T11, T02, T03, T07.
- Tarefas críticas, com subagente revisor antes de integrar: T02 (download com verificação SHA-256) e T11 (segredos: confira que o arquivo do cofre não contém o segredo em claro e que Debug/Display não vazam).
- Atenção especial na integração:
  - T02 mexe em kage-core-cli/src/main.rs, onde a T01 já adicionou a variante Transcribe: mantenha as duas variantes e os dois braços do match.
  - T02 e T10 (lote 3) compartilham kage-core-stt: o lote 3 partirá do resultado daqui.
  - T11: os testes que tocam o Keychain ficam #[ignore]; confirme isso e leve o roteiro para o mantenedor.
  - T02: a T02 só inclui entradas Whisper no catálogo se tiver SHA-256 de fonte oficial; se o relatório disser que ficaram fora, registre como pendência no MEMORY.md.
- Na consolidação (passo 6), além do protocolo: marque no definition-of-done.md §5 a linha "transcribe e models na CLI" como ✅ (ou ⏳ hardware) com a evidência, e diga ao mantenedor que, com T01 e T02 integradas e a busca medida, só falta a troca de saída de áudio para fechar o Marco 0.
- Roteiro de hardware esperado na resposta final: T11 (rodar os testes --ignored do Keychain) e, se a T02 trouxer, um download real de modelo pequeno.
````

---

## Lote 3 (T04, T08, T09, T10)

````text
Você é o ORQUESTRADOR do LOTE 3 (último) da onda 1 do kage-koe. Tarefas: T04, T08, T09 e T10 de docs/handoff/tarefas.md, um subagente por tarefa, cada um em um git worktree isolado. Responda e escreva os documentos em português (pt-BR).

Siga integralmente docs/handoff/prompts/protocolo-orquestrador.md (leitura obrigatória, regras, preparação, disparo, integração, salvaguardas, fechamento, parada e resposta final) com N = 3. Cada subagente recebe o texto de docs/handoff/prompts/briefing-subagente.md.

Específico do lote 3:
- Pré-condição (passo 2.3): os LOTES 1 e 2 precisam estar integrados. Confira que T01, T02, T03, T05, T06, T07, T11 e T12 estão em ✅ ou ⏳ em docs/handoff/tarefas.md e em git log. Se não, pare e avise.
- Espaço em disco: ~40 GB livres, porque a T04 compila o typst.
- Subagentes: T04 (motor PDF Typst), T08 (agendador), T09 (calendário), T10 (SpeechAnalyzer). Use .agents/skills/lang-rust em todas. Para a T10, avise o subagente de que ela é a única que mexe na ponte Swift e que NÃO pode mudar a interface Rust StreamingSttSession.
- Ordem de integração: T04, T08, T09, T10.
- Tarefas críticas, com subagente revisor antes de integrar: T04 (sandbox do Typst: #read("/etc/passwd") e caminhos fora do virtual FS precisam falhar) e T10 (conferir a compatibilidade de ABI e o fallback para o SFSpeechRecognizer).
- Atenção especial na integração:
  - T04: o conversor já tem a T03 integrada; mantenha as duas versões de Cargo.toml e lib.rs. Registre o benchmark de PDF (< 100 ms em --release) e a origem/licença das fontes embutidas.
  - T08: o subagente deve ler docs/rfcs/08-workflows.md (da T12). Se a RFC apontar um formato de gatilho que contradiz as primitivas da T08, registre a divergência em "Desvios da RFC" no relatório e no MEMORY.md, e não force a integração.
  - T10: rode também swift build --package-path native/macos-bridge e o clippy com --features macos-live. O roteiro de hardware compara os backends analyzer e legacy com live_probe.
- Na consolidação (passo 6), além do protocolo: marque a onda 1 como concluída em docs/handoff/tarefas.md, mova as tarefas da onda 2 (T13 a T20) para a seção "Próximo" com os critérios de aceite ainda por detalhar, e proponha ao mantenedor a divisão da onda 2 em lotes de 4 (não a execute).
- Roteiro de hardware esperado na resposta final: T10 (live_probe com KAGE_APPLE_SPEECH_BACKEND=analyzer e com legacy, comparando latência e precisão).
````

---

## Se um lote for interrompido (cota, travamento, terminal fechado)

Nada se perde: o trabalho de cada subagente fica commitado na branch do worktree dele, e as integrações já feitas estão na branch principal. Abra uma sessão nova e cole:

````text
Você é o ORQUESTRADOR retomando um lote interrompido da onda 1 do kage-koe. Responda em português (pt-BR).

Leia MEMORY.md (tabela "Em andamento": branches e worktrees dos subagentes), docs/handoff/tarefas.md e docs/handoff/prompts/protocolo-orquestrador.md. Depois, um comando por chamada, sem && nem ;:
- git status --short
- git log --oneline -15
- git worktree list
- git branch --list
- git tag --list "onda1-*"

Para cada tarefa do lote, descubra o estado e retome do ponto certo:
- Commit já integrado na branch principal (git cherry HEAD <branch> mostra "-"): marque ✅/⏳ e siga.
- Commit na branch do subagente e ainda não integrado: integre segundo o passo 4 do protocolo.
- Worktree com mudanças sem commit: NÃO descarte. Reabra o subagente (SendMessage, se ainda existir) ou inspecione o worktree e peça ao mantenedor como proceder.
- Tarefa que nem começou: dispare um novo subagente com o briefing, num novo worktree.

Nunca use git reset --hard, git clean, git branch -D nem git worktree remove fora do passo 6. Termine seguindo o protocolo (fechamento, critério de parada e resposta final).
````
