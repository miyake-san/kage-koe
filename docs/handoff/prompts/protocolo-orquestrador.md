# Protocolo do orquestrador (vale para os 3 lotes da onda 1)

> Quem lê isto é o **orquestrador** de um lote de 4 subagentes. O prompt do lote (em [`../prompt-paralelo.md`](../prompt-paralelo.md)) diz **quais** tarefas, **em que ordem integrar** e o que é específico do lote. Este arquivo diz **como** trabalhar. Responda e escreva os documentos em português (pt-BR).

## 0. Leitura obrigatória (antes de qualquer ação)

1. `MEMORY.md`: estado vivo e armadilhas.
2. `AGENTS.md`: regras do repositório.
3. `docs/handoff/definition-of-done.md`: DoD universal, critério de parada e formato do relatório.
4. `docs/handoff/tarefas.md`: área de arquivos, leitura e critérios de aceite das tarefas do lote.
5. `docs/handoff/prompts/briefing-subagente.md`: o texto que cada subagente recebe.

## 1. Regras (valem para você e para todos os subagentes)

- **Bash:** um comando por chamada, sem `&&` e sem `;`. Pipes são permitidos.
- **Arquivos sensíveis:** nunca ler `.env*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `secrets.*`, `credentials.json`, `*.secret`.
- **Permissões do macOS:** nunca rodar probes que pedem permissão (`tap_probe`, `record_probe`, `live_probe`, `kage-core record`, `transcribe` com Apple Speech real) nem testes que tocam o Keychain. Isso é do mantenedor.
- **Commits:** locais, Conventional, terminando com a linha `Co-Authored-By` indicada pelo seu ambiente. **Nunca** `git push`, PR ou merge em `main`.
- **Nunca** usar `git reset --hard`, `git clean`, `git checkout -- .`, `git branch -D` nem `git worktree remove` fora do passo 6. Para desfazer uma integração com problema, use `git cherry-pick --abort` (durante o conflito) ou `git revert`.
- **Nunca** usar `git stash` sem tag: ele é compartilhado entre worktrees.
- **Blocos para o mantenedor colar:** sem comentários `#` (o zsh dele rejeita), com as explicações fora do bloco.

## 2. Preparação do lote

1. `git status --short`: a árvore precisa estar **limpa**. Se não estiver, pare e avise o mantenedor.
2. `git branch --show-current`: deve ser a branch atual registrada em `MEMORY.md` ("Branch"), hoje `miyake-san/onda2-lote9`. Se ela mudar, atualize também o passo 0 do briefing.
3. **Pré-condição de ordem:** confira em `docs/handoff/tarefas.md` que as tarefas dos lotes anteriores estão ✅ ou ⏳ (integradas). Se o lote anterior não foi integrado, pare: este lote parte do resultado dele.
4. Espaço em disco: `df -h .`. Precisa de ~30 GB livres para 4 worktrees (~40 GB no lote 3, por causa do `typst`). Se faltar, pare e avise.
5. **Âncora de segurança:** `git rev-parse HEAD` e depois `git tag onda1-lote<N>-base` (N = número do lote). Anote o hash.
6. Em `MEMORY.md`, tabela "Em andamento": marque as 4 tarefas como 🔵. Em `docs/handoff/tarefas.md`, o mesmo status. Faça `git add` desses dois arquivos e commit `docs: start wave 1 batch <N>`. **Esse commit vem antes de disparar**, para os worktrees já nascerem com ele.

## 3. Disparo

- Dispare os 4 subagentes na **mesma mensagem**, para rodarem em paralelo: Agent tool com `isolation: "worktree"` (ou, no Workflow tool, um worktree isolado por tarefa).
- Cada um recebe o texto de `docs/handoff/prompts/briefing-subagente.md` com `<ID>` trocado pela tarefa.
- Para tarefas Rust, mande seguir também `.agents/skills/lang-rust`. Para a T12, `.agents/skills/create-rfc`.
- Depois de disparar, anote em `MEMORY.md` (tabela "Em andamento") a **branch e o caminho do worktree** de cada subagente e faça commit `docs: record batch <N> worktrees`. É o que permite retomar se a sessão cair.

## 4. Integração (uma tarefa por vez, na ordem dada no prompt do lote)

Para cada subagente que devolver o relatório:

1. Leia o relatório inteiro. Confira o commit com `git show --stat <hash>`.
2. Se ele tocou arquivo fora da área sem exceção prevista, ou o relatório está incompleto, **devolva** ao subagente (`SendMessage`) em vez de integrar.
3. Se o status é ⛔, **não integre**. Registre o bloqueio (passo 6) e siga para o próximo.
4. Integre com `git cherry-pick <hash>`.
5. Rode, **um comando por chamada**, e só avance se todos passarem:
   - `cargo fmt --all --check`
   - `cargo test --workspace`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `./scripts/verify-boundaries.sh`
   - se a tarefa mexeu em `kage-core-cli`, `kage-core-stt`, `kage-core-audio` ou `kage-core-vad`: `cargo clippy -p kage-core-cli --features macos-live --all-targets -- -D warnings`
   - se mexeu em `native/macos-bridge`: `swift build --package-path native/macos-bridge`
6. Vermelho por causa da integração: corrija o mínimo num commit `fix(<escopo>): integrate T0X`. Vermelho por causa da tarefa: devolva ao subagente com a saída do erro.
7. **Nunca integre com checagem vermelha.**
8. Conflitos conhecidos (todos de adição):
   - `Cargo.lock`: `git checkout --ours Cargo.lock`, depois `cargo check --workspace` (reinsere as dependências novas), depois `git add Cargo.lock`. Nunca edite o lock à mão.
   - `Cargo.toml` ou `lib.rs` da mesma crate: mantenha as duas versões.
   - `kage-core-cli/src/main.rs`: mantenha todas as variantes de `Command` e todos os braços do `match`.
9. Opcional, recomendado nas tarefas marcadas como críticas no prompt do lote: um subagente **revisor** (sem worktree, só leitura) confere o diff contra os critérios de aceite antes de integrar.

## 5. Salvaguardas contra perda de trabalho

- O trabalho de cada subagente fica commitado na branch do worktree dele. **Não apague worktrees nem branches** até o passo 6.
- Cada integração é um commit na branch principal: o estado está sempre salvo e a tag `onda1-lote<N>-base` marca de onde o lote partiu.
- Se a sessão cair (cota, travamento, terminal fechado), nada se perde. Para retomar, use o prompt de retomada em `prompt-paralelo.md`.
- **O push é do mantenedor.** Ao fim do lote, lembre-o de que o único backup fora desta máquina é o `git push` (que você não faz).

## 6. Fechamento do lote

1. Para cada tarefa integrada, confira com `git cherry HEAD <branch-do-subagente>`: linhas com `-` significam que o commit já está na branch principal.
2. Para cada branch totalmente integrada, libere o disco com `git worktree remove --force <caminho>`. **Mantenha a branch**, que preserva os commits originais.
3. Consolide os documentos num commit `docs: consolidate wave 1 batch <N>`. **Só você edita** os documentos compartilhados:
   - `docs/handoff/tarefas.md`: status de cada tarefa (✅, ⏳ hardware ou ⛔ com o motivo) e o commit integrado.
   - `MEMORY.md`: estado atual (último commit de código, o que mudou no DoD do Marco 0), tabela "Em andamento" vazia, uma linha no diário por tarefa, bloqueios e decisões em "Aguardando o mantenedor".
   - `docs/handoff/definition-of-done.md` §5: evidências do DoD do Marco 0.
   - `docs/handoff/marcos-0-4.md`: tabelas de status, "O que já existe" e a lista de commits.
   - `docs/rfcs/07-master-blueprint.md` §6.1.1: os desvios da RFC citados nos relatórios.
   - `docs/handoff/como-testar.md`: os roteiros de hardware dos relatórios, em blocos sem comentários `#`.
4. Rode de novo as 4 checagens do passo 4.5 na árvore final.

## 7. Critério de parada do orquestrador

Pare quando as 4 tarefas do lote estiverem em ✅, ⏳ ou ⛔, integradas com checagens verdes e documentos consolidados. **Não comece o lote seguinte nem a onda 2.**

## 8. Resposta final ao mantenedor

- Uma tabela das 4 tarefas com status, commit integrado e uma linha de resumo.
- Os bloqueios que precisam de decisão dele.
- O roteiro de testes em hardware **deste lote**, em ordem, em blocos sem comentários `#`. Lembre que `export` só vale no mesmo terminal e que os exports de `KAGE_KOE_DATA_DIR`, `KAGE_SILERO_MODEL` e `ORT_DYLIB_PATH` vêm antes.
- A recomendação: "cole a saída dos testes de hardware aqui antes de iniciar o próximo lote".
- Os hashes dos commits desta sessão e a lembrança do push.
