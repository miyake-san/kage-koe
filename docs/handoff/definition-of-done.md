# Definition of Done e critério de parada

> Este arquivo responde a duas perguntas que todo agente precisa responder antes de começar: **"quando a minha tarefa está pronta?"** e **"quando eu paro?"**.
> Se houver conflito, a ordem de precedência é: RFC 07 §5, depois este arquivo, depois os critérios da tarefa em [`tarefas.md`](tarefas.md).

## 1. Onde fica cada DoD

| Nível | Onde está | Quando vale |
|---|---|---|
| **Tarefa** (T01, T02…) | Critérios de aceite em [`tarefas.md`](tarefas.md) **mais** o DoD universal (§2 abaixo) | Fim de cada tarefa de um agente |
| **Fatia** (Marco N, fatia M) | Entregas da fatia em [RFC 07 §5](../rfcs/07-master-blueprint.md#5-roadmap-de-implementação-incremental-marcos-0-a-4) + "Ao terminar uma fatia" ([handoff §10](marcos-0-4.md#10-ao-terminar-uma-fatia)) | Quando todas as tarefas da fatia terminam |
| **Marco** (0 a 4) | "Definition of Done (DoD)" de cada marco na [RFC 07 §5](../rfcs/07-master-blueprint.md#5-roadmap-de-implementação-incremental-marcos-0-a-4), que é a fonte canônica; o handoff tem um espelho | O marco fecha quando todos os itens estão ✅, inclusive os de hardware |

## 2. DoD universal de tarefa

Uma tarefa só está **pronta** quando **todos** os itens abaixo são verdadeiros.

1. **Critérios de aceite:** cada critério da tarefa em [`tarefas.md`](tarefas.md) está cumprido. Quando um critério é verificável por código, há um teste automatizado com nome citado no relatório, e esse teste falharia sem a mudança.
2. **Checagens verdes.** Rode cada comando numa chamada separada, sem `&&`:
   ```bash
   cargo fmt --all --check
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   ./scripts/verify-boundaries.sh
   ```
   - Se mexeu em `kage-core-cli`, `kage-core-stt`, `kage-core-audio` ou `kage-core-vad` com código atrás de feature macOS, rode também `cargo clippy -p kage-core-cli --features macos-live --all-targets -- -D warnings`.
   - Se mexeu em `native/macos-bridge`, rode também `swift build --package-path native/macos-bridge`.
   - Durante o desenvolvimento, use `-p <crate>` para ir mais rápido. A suíte completa é obrigatória no fim.
3. **Sem atalhos:**
   - nenhum `todo!()`, `unimplemented!()` ou `#[ignore]` novo sem motivo escrito ao lado;
   - nenhum `#[allow(...)]` só para calar o clippy;
   - nenhum teste removido ou enfraquecido para passar.
4. **Fronteiras respeitadas:**
   - dependências novas só se estiverem na tabela da [RFC 07 §1](../rfcs/07-master-blueprint.md) para aquela crate. Fora dela, a dependência é um desvio a registrar (item 6) ou uma decisão do mantenedor (§3);
   - o core continua sem depender de módulos, Tauri ou UI;
   - `rusqlite` continua só no storage.
5. **Persistência anti-perda intacta:** nenhuma mudança faz o áudio passar por STT ou rede antes de estar em disco.
6. **Desvios registrados:** se o código diverge da RFC, o relatório diz qual seção e por quê. Quem registra na [RFC 07 §6.1.1](../rfcs/07-master-blueprint.md) é o orquestrador; em modo solo, você mesmo.
7. **Hardware separado:** o que depende de mic, áudio do sistema, fala ou Keychain fica marcado **"⏳ hardware"**, com um roteiro de teste pronto para o mantenedor colar (sem comentários `#`). A tarefa termina como "pronta para validação", nunca como "validada".
8. **Commit local:** um commit [Conventional](https://www.conventionalcommits.org/) por tarefa (`feat(converter): …`, `fix(storage): …`), terminando com a linha `Co-Authored-By` que o seu ambiente indicar. **Nunca faça push.**
9. **Estado atualizado:**
   - em **modo solo**, atualize [`MEMORY.md`](../../MEMORY.md) (estado, em andamento, diário), o status da tarefa em [`tarefas.md`](tarefas.md) e as tabelas do [handoff](marcos-0-4.md);
   - em **modo paralelo**, não edite esses arquivos compartilhados. Mande as informações no relatório (§4) e o orquestrador consolida.

## 3. Critério de parada

### Pare com sucesso
Quando todos os itens do §2 estão ✅, faça o commit e entregue o relatório (§4). **Não continue** depois disso. Melhorias fora do escopo vão no relatório como sugestão.

### Pare e devolva como bloqueado (⛔)
Se qualquer item abaixo acontecer, **pare imediatamente**, faça commit do que estiver consistente (ou nada) e entregue o relatório explicando o bloqueio:

1. A tarefa precisa de **hardware ou permissão TCC** (mic, áudio do sistema, reconhecimento de fala, Keychain) para avançar além do que testes automáticos cobrem.
2. A tarefa precisa de uma **decisão do mantenedor**:
   - uma das decisões em aberto do [`MEMORY.md`](../../MEMORY.md);
   - mudar o contrato público (trait, struct ou evento) de uma crate fora da sua área;
   - uma dependência fora da tabela da RFC 07 §1;
   - escolher entre duas leituras da RFC que se contradizem.
3. A tarefa precisa de **credencial, segredo, conta ou rede autenticada**.
4. Avançar exigiria **editar arquivos fora da sua área** (definida na tarefa), além das exceções listadas nela.
5. O **mesmo erro persiste após 3 tentativas** de correção com abordagens diferentes.
6. Os **critérios de aceite são ambíguos** ou impossíveis de verificar como estão escritos.
7. A estimativa passou de ~2× o tamanho previsto e ainda falta muito. Nesse caso, entregue o que está pronto e proponha como dividir o resto.

### Nunca faça
- Ampliar o escopo "já que estou aqui".
- Desligar testes ou lints, usar `--no-verify` ou commitar com checagem vermelha.
- Fazer push, abrir PR, fazer merge na branch de integração (isso é do orquestrador) ou apagar trabalho de outro agente.
- Rodar probes que pedem permissão do macOS (`tap_probe`, `record_probe`, `live_probe`, `record`, `transcribe` com Apple Speech real).
- Ler arquivos sensíveis (`.env*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `secrets.*`, `credentials.json`, `*.secret`).
- Usar `git stash` sem tag (ele é compartilhado entre worktrees).

## 4. Relatório final (obrigatório)

Todo agente termina com este relatório, em pt-BR:

```text
Tarefa: T0X: <título>
Status: ✅ pronta | ⏳ pronta para validação em hardware | ⛔ bloqueada
Branch/worktree: <nome>  ·  Commit(s): <hash> <mensagem>
Critérios de aceite:
  1. ✅ <critério>: teste <nome_do_teste>
  2. ❌ <critério>: <por quê>
Checagens: fmt ✅ | test ✅ (<N> testes) | clippy ✅ | clippy macos-live ✅/n.a. | boundaries ✅ | swift n.a.
Arquivos fora da área tocados: <nenhum | lista + motivo>
Dependências novas: <crate@versão → crate, ou nenhuma>
Desvios da RFC: <seção: o quê e por quê, ou nenhum>
Para o MEMORY.md / handoff: <1–3 linhas que o orquestrador deve registrar>
Roteiro para o mantenedor (hardware): <bloco sem comentários #, ou n.a.>
Bloqueio / próximo passo sugerido: <texto>
```

## 5. DoD do Marco 0 (status)

| Item do DoD (RFC 07 §5) | Status | Evidência / o que falta |
|---|---|---|
| `kage-core record` grava mic + áudio do sistema em dual-track (FLAC + `transcript.txt`/`.json` + `metadata.json`), sem o indicador de *Screen Recording* | ✅ | Rodadas 10 e 12 do [handoff](marcos-0-4.md) |
| `SIGKILL` + `kage-core doctor` recupera ≥ 90% do áudio e conclui o FLAC | ✅ | Rodada 13: 49,184 s recuperados de 00:49 (~100%); duração corrigida em `30b151c` |
| `kage-core search` responde em < 1 ms, ignorando acentos | ✅ | Benchmark da T06 (lote 1): 1.000 sessões × 50 segmentos, mediana do `search` em --release = **37,4 µs** (< 1 ms) |
| Fatia 4: `transcribe` e `models` na CLI | ✅ | **T01** `kage-core transcribe` validada em hardware (§2g) e **T02** `kage-core models` (`b09413f`) integrada (catálogo + download com SHA-256). Com a busca medida (37 µs) e T01/T02 na CLI, a fatia está completa |
| §4.0: trocar a saída de áudio durante a captura | ✅ | 2026-12-24, sessão `5680cb95`: alto-falante ↔ WH-1000XM5 nos dois sentidos com vídeo tocando; 60,0 s, 0 frames descartados, fala do sistema transcrita antes e depois; maior silêncio com o vídeo tocando: 217 ms |

**Marco 0 fechado em 2026-12-24: a tabela está toda ✅.** Não depende do `SpeechAnalyzer`, que foi movido para o Marco 1: a T10 está integrada (`ec695f4`) e aguarda só a comparação em hardware ([`como-testar.md` §2j](como-testar.md)). A onda 2 (lotes 4 a 6) não muda este quadro; a T24 e a T28 reforçam a gravação anti-perda (disco antes da análise, pânico isolado, análise lenta não atrasa o disco), sem item novo de hardware.
