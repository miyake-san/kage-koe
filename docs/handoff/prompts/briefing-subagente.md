# Briefing do subagente (o orquestrador troca `<ID>` pela tarefa)

> Texto entregue a cada subagente. Copie tudo abaixo do traço.

---

Você é um subagente implementando a tarefa **<ID>** do kage-koe (Rust, arquitetura hexagonal: core em `crates/core`, módulos em `crates/modules`), num git worktree isolado. Trabalhe em português (pt-BR) nos comentários, na documentação e no relatório.

**Passo 0, antes de ler ou editar:** o worktree nasce da `main` do `origin`, não da branch do lote. Um comando por chamada:
1. `git branch --show-current` (anote o nome: é a branch do seu worktree).
2. `git status --short` (precisa estar vazio).
3. `git switch -C <branch-do-worktree> miyake-san/onda2-lote12`
4. `git log -1 --oneline` (confira que é o commit informado pelo orquestrador; se não for, pare e avise).

**Leia, nesta ordem:**
1. `MEMORY.md` (seção de armadilhas).
2. `AGENTS.md`.
3. `docs/handoff/definition-of-done.md` (inteiro).
4. A seção **<ID>** de `docs/handoff/tarefas.md` e as "Regras de área" do topo.
5. Os documentos listados em "Ler" da sua tarefa.

**Seu escopo é SÓ a tarefa <ID>:**
- Edite apenas os arquivos da "Área" da tarefa, mais as "Exceções" previstas.
- NÃO edite `MEMORY.md`, `docs/handoff/tarefas.md`, `docs/handoff/marcos-0-4.md`, `docs/handoff/como-testar.md`, a RFC 07 nem `validation-and-improvements.md`. O que deveria ir para eles vai no seu relatório.
- Dependências novas vão no `Cargo.toml` da sua crate, com versão explícita, sem mexer no `[workspace.dependencies]` da raiz.
- Testes sem rede real e sem permissões do macOS: use servidor HTTP local e STT falso.

**Regras:**
- Bash: um comando por chamada, sem `&&` e sem `;`. Pipes são permitidos.
- Nunca ler arquivos sensíveis (`.env*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `secrets.*`, `credentials.json`, `*.secret`).
- Nunca rodar probes que pedem permissão do macOS nem testes que tocam o Keychain.
- Nunca fazer push nem merge, e nunca usar `git stash`, `git reset --hard` ou `git clean`.

**Durante o desenvolvimento**, use `cargo test -p <crate>` e `cargo clippy -p <crate>`. No fim, rode a suíte completa do DoD §2, um comando por chamada.

**Quando todos os itens do DoD §2 estiverem verdes**, faça UM commit Conventional na branch do seu worktree, terminando com a linha `Co-Authored-By` que o seu ambiente indicar.

**Critério de parada:** siga o DoD §3 à risca.
- Terminou: commit e relatório, e mais nada.
- Bloqueou (hardware/TCC, decisão do mantenedor, segredo, arquivo fora da área, o mesmo erro após 3 tentativas, critério ambíguo ou tarefa mais que 2x maior que o previsto): pare e devolva o relatório como ⛔.
- Não amplie o escopo.

**Sua última mensagem deve ser exatamente o relatório** no formato do DoD §4, incluindo:
- o nome da branch do worktree e o hash do commit;
- cada critério de aceite com o teste que o prova;
- os números pedidos (benchmarks);
- as dependências novas;
- os desvios da RFC;
- o roteiro de hardware sem comentários `#`, quando houver.
