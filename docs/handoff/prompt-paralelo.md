# Prompt: onda 1 com 12 subagentes em paralelo

> **Como usar:** abra o Claude Code na raiz deste repositório (ou da worktree), na branch `miyake-san/chore-rust-workspace-setup`, com a árvore limpa. Copie **tudo** que está dentro do bloco abaixo e cole como uma única mensagem.
>
> **Custo:** são 12 agentes ao mesmo tempo, então o consumo de tokens é alto. Cada worktree compila o workspace do zero; a pasta `target/` ocupa ~3–6 GB por worktree, e o `typst` do T04 é a mais pesada. O próprio prompt manda conferir o disco e dividir em 2 lotes de 6 se faltar espaço.
>
> **Depois:** quando o orquestrador terminar, ele traz um roteiro de testes em hardware. Rode no seu terminal e cole a saída de volta, como nas rodadas anteriores.

````text
Use um workflow com subagentes em paralelo para executar a ONDA 1 do kage-koe: as 12 tarefas T01 a T12 de docs/handoff/tarefas.md, um subagente por tarefa, cada um em um git worktree isolado. Você é o ORQUESTRADOR. Responda e escreva os documentos em português (pt-BR).

1. Contexto obrigatório. Leia antes de disparar qualquer coisa:
   - MEMORY.md (estado vivo e armadilhas);
   - AGENTS.md (regras do repositório);
   - docs/handoff/definition-of-done.md (DoD universal, critério de parada, formato do relatório);
   - docs/handoff/tarefas.md (área de arquivos, leitura e critérios de aceite de cada tarefa).

2. Regras que valem para você e para todos os subagentes:
   - Bash: um comando por chamada, sem && e sem ; (política da organização). Pipes são permitidos.
   - Nunca ler arquivos sensíveis (.env*, *.pem, *.key, *.p12, *.pfx, secrets.*, credentials.json, *.secret).
   - Nunca rodar probes que pedem permissão do macOS (tap_probe, record_probe, live_probe, kage-core record, transcribe com Apple Speech real) nem testes que tocam o Keychain.
   - Commits locais Conventional, terminando com a linha: Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
   - Nunca fazer push, abrir PR ou fazer merge em main.
   - Nunca usar git stash sem tag: ele é compartilhado entre worktrees.
   - Blocos de comando para o mantenedor colar: sem comentários # (o zsh dele rejeita), com as explicações fora do bloco.

3. Preparação:
   - Confirme a árvore limpa com git status --short e anote o commit base com git rev-parse HEAD.
   - Confira o disco com df -h . e verifique se há pelo menos ~70 GB livres. Se houver menos, dispare em 2 lotes de 6: primeiro T01 a T06, depois T07 a T12.
   - Registre em MEMORY.md, na tabela "Em andamento", as 12 tarefas como 🔵, e faça commit desse ajuste antes de disparar, para que os worktrees já nasçam com ele.

4. Disparo:
   - Dispare os subagentes na MESMA mensagem, para rodarem em paralelo. Use o Agent tool com isolation "worktree" (ou, se usar o Workflow tool, garanta um worktree isolado por tarefa).
   - Cada subagente recebe o BRIEFING DO SUBAGENTE abaixo, com <ID> trocado pela tarefa. Para tarefas Rust, mande ele seguir também .agents/skills/lang-rust. Para a T12, mande seguir .agents/skills/create-rfc.

5. Integração, depois que cada subagente devolve o relatório:
   - Leia o relatório e confira o commit do subagente com git show --stat <hash>. Se ele tocou arquivo fora da área sem exceção prevista, devolva ao subagente (SendMessage) em vez de integrar.
   - Integre na branch atual com git cherry-pick dos commits dele, nesta ordem para reduzir conflitos: T05, T06, T11, T02, T01, T03, T04, T07, T08, T09, T10, T12. Se um subagente atrasar, integre os outros e volte a ele depois.
   - Conflito em Cargo.lock: rode git checkout --ours Cargo.lock, depois cargo check --workspace (que reinsere as dependências novas), depois git add Cargo.lock. Nunca edite o lock à mão.
   - Conflito em kage-core-cli/src/main.rs (T01 e T02): mantenha as duas variantes do enum Command e os dois braços do match.
   - Conflito em Cargo.toml ou lib.rs da mesma crate (T03 e T04 no converter, T06 e T11 no storage): mantenha as duas versões.
   - Depois de CADA integração, rode, um por chamada:
     - cargo fmt --all --check
     - cargo test --workspace
     - cargo clippy --workspace --all-targets -- -D warnings
     - ./scripts/verify-boundaries.sh
     - para T01, T02 e T10, também: cargo clippy -p kage-core-cli --features macos-live --all-targets -- -D warnings
     - para T10, também: swift build --package-path native/macos-bridge
   - Se algo ficar vermelho:
     - por causa da integração, corrija o mínimo num commit "fix(<escopo>): integrate T0X";
     - por causa da tarefa, devolva ao subagente com a saída do erro.
   - Nunca integre com checagem vermelha.
   - Opcional, recomendado para T01, T05, T06 e T10: peça a um subagente revisor (sem worktree, só leitura) que confira o diff contra os critérios de aceite da tarefa antes de integrar.

6. Consolidação dos documentos (só você edita os documentos compartilhados). No fim, num commit "docs: consolidate wave 1":
   - docs/handoff/tarefas.md: status de cada tarefa (✅, ⏳ hardware ou ⛔ com o motivo) e o commit integrado.
   - MEMORY.md:
     - estado atual, com o último commit e o que fecha o DoD do Marco 0 (tabela §5 do definition-of-done.md);
     - tabela "Em andamento" vazia;
     - uma linha no diário por tarefa integrada;
     - bloqueios em "Aguardando o mantenedor".
   - docs/handoff/definition-of-done.md §5: atualize a tabela do Marco 0 com as evidências (T01, T02 e o número do benchmark de busca do T06).
   - docs/handoff/marcos-0-4.md: tabelas de status, "O que já existe" e a lista de commits relevantes.
   - docs/rfcs/07-master-blueprint.md §6.1.1: os desvios da RFC citados nos relatórios.
   - docs/rfcs/README.md e RFC 07 §6.1.2: um link para a nova docs/rfcs/08-workflows.md (T12).
   - docs/handoff/como-testar.md: as seções de roteiro de hardware que vieram nos relatórios (T01 §2g, T10 SpeechAnalyzer, T11 Keychain), com blocos sem comentários #.

7. Critério de parada do orquestrador. Pare quando as 12 tarefas estiverem em ✅, ⏳ ou ⛔, integradas com as checagens verdes e os documentos consolidados. NÃO comece a onda 2 sem a aprovação do mantenedor.

8. Resposta final para mim:
   - uma tabela T01 a T12 com status, commit e uma linha de resumo;
   - os bloqueios que precisam de decisão minha;
   - o roteiro de testes em hardware, em ordem, em blocos sem comentários #, lembrando que export só vale no mesmo terminal e que os exports de KAGE_KOE_DATA_DIR, KAGE_SILERO_MODEL e ORT_DYLIB_PATH vêm antes.

===== BRIEFING DO SUBAGENTE (troque <ID>) =====

Você é um subagente implementando a tarefa <ID> do kage-koe (Rust, arquitetura hexagonal; core em crates/core, módulos em crates/modules), num git worktree isolado. Trabalhe em português (pt-BR) nos comentários, na documentação e no relatório.

Leia, nesta ordem:
- MEMORY.md (seção de armadilhas);
- AGENTS.md;
- docs/handoff/definition-of-done.md (inteiro);
- a seção <ID> de docs/handoff/tarefas.md e as "Regras de área" do topo;
- os documentos listados em "Ler" da sua tarefa.

Seu escopo é SÓ a tarefa <ID>:
- Edite apenas os arquivos da "Área" da tarefa, mais as "Exceções" previstas.
- NÃO edite MEMORY.md, docs/handoff/tarefas.md, docs/handoff/marcos-0-4.md, docs/handoff/como-testar.md, a RFC 07 nem validation-and-improvements.md. O que deveria ir para eles vai no seu relatório.
- Dependências novas vão no Cargo.toml da sua crate, com versão explícita, sem mexer no [workspace.dependencies] da raiz.
- Testes sem rede real e sem permissões do macOS: use servidor HTTP local e STT falso.

Regras:
- Bash: um comando por chamada, sem && e sem ;. Pipes são permitidos.
- Nunca ler arquivos sensíveis (.env*, *.pem, *.key, *.p12, *.pfx, secrets.*, credentials.json, *.secret).
- Nunca rodar probes que pedem permissão do macOS nem testes que tocam o Keychain.
- Nunca fazer push nem merge, e nunca usar git stash.

Durante o desenvolvimento, use cargo test -p <crate> e cargo clippy -p <crate>. No fim, rode a suíte completa do DoD §2, um comando por chamada.

Quando todos os itens do DoD §2 estiverem verdes, faça UM commit Conventional na branch do seu worktree, terminando com: Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>

Critério de parada: siga o DoD §3 à risca.
- Terminou: commit e relatório, e mais nada.
- Bloqueou (hardware/TCC, decisão do mantenedor, segredo, arquivo fora da área, o mesmo erro após 3 tentativas, critério ambíguo ou tarefa mais que 2x maior que o previsto): pare e devolva o relatório como ⛔.
- Não amplie o escopo.

Sua última mensagem deve ser exatamente o relatório no formato do DoD §4, incluindo:
- o nome da branch do worktree e o hash do commit;
- cada critério de aceite com o teste que o prova;
- os números pedidos (benchmarks);
- as dependências novas;
- os desvios da RFC;
- o roteiro de hardware sem comentários #, quando houver.
````
