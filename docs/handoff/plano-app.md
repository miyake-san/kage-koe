# Plano para finalizar o app (Marco 1)

> **Para que serve:** dizer o que já existe, o que falta e em que ordem fazer para ter o `KageKoe.app` instalado e em uso no macOS. Escrito em 2026-12-24 a partir da leitura do código, não só das RFCs.
>
> - **Canônico:** [RFC 07 §5, Marco 1](../rfcs/07-master-blueprint.md#5-roadmap-de-implementação-incremental-marcos-0-a-4). Este plano recorta e ordena; o que ele adia está dito abaixo.
> - **Status:** todos os lotes **10 a 13** (T43–T52) já estão integrados na **`main`** (PRs #5 `4c770c2` e **#6 `b038219`**, 2026-12-30; fichas em [`tarefas.md`](tarefas.md)). O app foi instalado e passou nas etapas 1–3 do [`como-testar.md` §2x](como-testar.md); faltam as etapas 4 (compartilhamento de tela) e 5 (casos raros).

## 1. O que é a primeira versão

O app está pronto para uso diário quando:

1. abre sem ícone no Dock, só com o ícone na barra de menus;
2. `Cmd+Shift+R` inicia e para a gravação, com a entrada e a saída padrão do sistema (headset incluído);
3. a legenda ao vivo aparece numa janela pequena que não rouba o foco;
4. `Cmd+Shift+H` esconde todas as janelas e a gravação continua;
5. a janela principal lista as sessões, busca, toca o áudio, mostra a transcrição e edita as notas;
6. reinstalar uma versão nova não pede as permissões de novo.

**Fica para depois:** resumo por LLM na interface, calendário, conversão e exportação pela interface, Whisper ao vivo, cofre de chaves, Windows e Linux. As partes que já existem continuam disponíveis pela linha de comando.

## 2. O que já existe

| Parte | Estado | Onde |
|---|---|---|
| Captura, gravação à prova de crash, FLAC | ✅ validado em hardware | `kage-core-audio`, `kage-core-storage` |
| Orquestrador de sessão (`start`, `pump`, `stop`) | ✅ independente de SO, testado com mock | `kage-core-cli/src/recording.rs` (lib) |
| Apple Speech ao vivo, `SpeechAnalyzer` e legado | ✅ validado | `kage-core-stt` |
| Worker do Whisper com encerramento por ociosidade | ✅ pela CLI (`transcribe --engine whisper`) | `kage-worker-stt` |
| Download e verificação de modelos | ✅ | `kage-core-stt` (`model-download`) |
| Listar, buscar, salvar notas com conflito por SHA | ✅ | `SessionStore` |
| Ator de sessão: iniciar, parar, marcar, encerrar ao sair | ✅ T44 na `main` (uso essencial §2x etapa 3 ✅; faltam etapas 4–5) | `kage-core-cli/src/session_actor.rs` e `live_session.rs` |
| Detalhe da sessão e marcadores | ✅ T45 | `SessionStore::get_session_detail`, `add_bookmark` |
| Configuração (`config.toml`) | ✅ T46 | `kage-core-cli/src/config.rs`; `kage-core status` mostra os valores |
| Casca Tauri: barra de menus, atalhos, saída segura, comandos e eventos | 🟡 T47 na `main` (§2x etapas 1–3 ✅; faltam 4–5) | `apps/desktop/src-tauri` (fora do workspace) |
| `KageMacStealth`: esconder tudo, legenda ao vivo no HUD, observador de compartilhamento | 🟡 T48 e T50 na `main` (§2x etapas 1–3 ✅; faltam 4–5) | `native/macos-bridge/Sources/KageMacStealth` |
| Interface: lista, busca, áudio com transcrição, notas, gravação | 🟡 T49 na `main` (§2x etapas 1–3 ✅; faltam 4–5) | `apps/desktop/ui` |
| Bundle completo `KageKoe.app` + Silero v5 | 🟡 T51 na `main` (instalado com certificado local; `doctor` ok; faltam §2x etapas 4–5) | `scripts/build-macos.sh`, `apps/desktop/src-tauri` |
| Scripts de assinatura e instalação | ✅ T43 executado em 2026-12-30 (certificado local + instalação ok) | `scripts/` |

As quatro lacunas que este plano apontava (configuração nunca lida, Silero só por variável de ambiente, sem detalhe da sessão, marcadores sem gravação) fecharam no lote 10.

## 3. Tarefas, em ordem

### Lote 10: base que não depende da interface (T43, T45 e T46 em paralelo; depois a T44)

| ID | Tarefa | Área | Pronto quando |
|---|---|---|---|
| **T43** | Assinatura e instalação | `scripts/setup-macos-codesign.sh`, `scripts/install-macos.sh`, `justfile`, `entitlements*.plist` | detecta certificado duplicado; não esconde falha do `set-key-partition-list`; assina de dentro para fora, sem `--deep`; troca o app em `/Applications` guardando o anterior até a nova versão ser verificada; encerra também `kage-core`, `kage` e o worker. `bash -n` verde; **quem executa é o mantenedor** |
| **T44** | Ator de sessão | `kage-core-cli` (módulo novo na lib) | consome `StartSession`, `StopSession` e `AddBookmark`; uma sessão por vez; repassa parciais e finais; parar ou fechar o app finaliza a sessão; testado com o backend mock |
| **T45** | Leitura do detalhe e marcadores | `kage-core-storage` | devolve metadados, transcrição, notas e SHA, resumo e caminho do áudio dentro da raiz; grava e lê marcadores |
| **T46** | Configuração | crate ou módulo novo no core; `make_vad` recebe os caminhos por parâmetro | lê o `config.toml` com padrões seguros; arquivo ausente ou inválido não impede gravar; Silero e idioma vêm daí, com as variáveis de ambiente por cima |

A T44 vem depois porque usa o marcador da T45 e a configuração da T46.

### Lote 11: a casca (T52 primeiro, depois T47; T48 em paralelo na ponte Swift)

| ID | Tarefa | Área | Pronto quando |
|---|---|---|---|
| **T52** ✅ | Recuperação com outro processo ativo | `kage-core-storage` | abrir o app não fecha nem limpa uma sessão que a CLI ainda está transcrevendo ou convertendo; ficha em [`tarefas.md`](tarefas.md) |
| **T47** | Casca Tauri | `apps/desktop/src-tauri`, `Cargo.toml` da raiz | tray, `Cmd+Shift+R/H/M`, estado das permissões, comandos `start_recording`, `stop_recording`, `list_sessions`, `get_session_detail`, `search_sessions` e `save_manual_notes`, eventos `kage://core-event`; correções do `Info.plist`, da CSP (`media-src`, `connect-src`) e das capabilities já apontadas na auditoria |
| **T48** | `KageMacStealth` | `native/macos-bridge` (alvo e header novos) | C-ABI para esconder tudo, HUD não ativável e observador de compartilhamento de tela; `swift build` verde |

### Lote 12: a interface (2 em paralelo)

| ID | Tarefa | Área | Pronto quando |
|---|---|---|---|
| **T49** | Janela principal | `apps/desktop/ui` | lista, busca, player sincronizado com a transcrição, notas com aviso de conflito |
| **T50** | HUD de legenda ao vivo | `NSPanel` nativo em `KageMacStealth` (decisão 1) | mostra parciais e finais por canal e o aviso de silêncio; não rouba o foco |

### Lote 13: empacotar e validar

| ID | Tarefa | Área | Pronto quando |
|---|---|---|---|
| **T51** | Bundle completo | `tauri.conf.json`, `justfile` | `just build-macos` gera o `.app` com o worker, a ONNX Runtime e a ponte Swift; `just install-macos` instala; roteiro de aceite em `como-testar.md` |

Depois da T51, o mantenedor roda o aceite da seção 5. Com ele verde, o Marco 1 fecha.

### O que o lote 10 deixou para os próximos

**T47 (casca):**
- **Criar:** abrir o store, chamar `recover_on_startup`, depois `session_actor::spawn` com `live_session::mac_session_planner`. Guardar o `CommandBus` **e** o `SessionHandle`: largar um dos dois encerra a gravação.
- **Sair:** segurar a saída e esperar `shutdown()`, com um prazo do app **acima de 40 s** (30 s para a transcrição terminar, mais até 10 s se o encerramento for refeito). O início e a parada do Core Audio não têm prazo próprio.
- **Permissões antes da primeira gravação.** O pedido de permissão de fala segura o início por até 10 s, e a sessão sairia só com áudio.
- **Livre para gravar de novo** é o estado `Idle` em `watch_state`, não o evento `SessionCompleted`.
- **Recuperação** (`recover_on_startup`) só com o ator em `Idle`; repetir depois de uma `SessionFailed`, passados 30 s. Com a T52 integrada, pode rodar ao abrir o app: sessões de outros processos aparecem em `sessions_in_use` e não são tocadas. Mostrar ao usuário as `failed_sessions`.
- **Atalhos e `[stealth]`:** a T46 não lê essa seção.
- **Janelas (T48, `kage_mac_stealth.h`):** ligar o observador **antes** de mostrar uma janela, consultar `share_state` e desligá-lo quando não houver mais nenhuma; `hud_show` não verifica compartilhamento. `hud_create` só depois de existir o `NSApplication` do Tauri. Fora da thread principal, não chamar segurando um lock que ela possa querer.

**T49 (janela):**
- Abrir o áudio só por `audio_path`; `metadata.audio.filename` vem cru do arquivo.
- Sem notas (`notes: None`), salvar com `expected_sha256 = Some("")`, nunca `None`, que sobrescreve sem verificar. Se houver aviso de `notes.md`, bloquear a edição.
- Um `TranscriptPartial` com texto vazio apaga a legenda daquele canal (vale também para a T50).

**T51 (bundle):**
- O `fetch-vad-assets.sh` baixa por padrão para `~/kage-teste`; o app procura em `~/Meetings/_system`. O `models download` não traz a ONNX Runtime.
- O link `/usr/local/bin/kage-core` pode impedir que a CLI ache o worker do Whisper ao lado do binário real (`locate_worker` não resolve links). A verificar.
- O `kage` não tem `Info.plist` embutido.

### O que o lote 11 deixou para os próximos

O app compila e tem testes, mas **nunca foi aberto**. Checagens: `just lint-desktop` e `just test-desktop`. Ele tem `Cargo.lock` próprio: ao atualizar uma crate partilhada, atualize os dois.

**T49 (janela): contrato com o Rust.** Argumentos em `snake_case`; `?` = opcional.

| Comando | Entrada | Saída |
|---|---|---|
| `start_recording` | `mode?` (padrão `MeetingDualTrack`), `title?` (≤ 200) | id da sessão |
| `stop_recording` | `session_id` | `{session_id, status, ended_at, segment_count, warnings}` |
| `add_session_bookmark` | `session_id`, `timestamp_ms?`, `label?` (≤ 200) | `Bookmark`; só na sessão ativa |
| `list_sessions` | `limit?` (1–200, padrão 50), `offset?` | `SessionSummary[]` |
| `get_session_detail` | `session_id` | `SessionDetail`; libera o `audio_path` para `asset:` |
| `search_sessions` | `query` (≤ 500), `limit?` (1–100, padrão 30) | `SearchHit[]` |
| `save_manual_notes` | `session_id`, `markdown` (≤ 2 MiB), `expected_sha256` (obrigatório; `""` = não havia notas) | SHA-256 novo |
| `panic_hide` | nenhuma | nada |
| `get_session_state` | nenhuma | `SessionState` |
| `get_runtime_permissions_status` | nenhuma | `{microphone, speech_recognition, system_audio}` |

- **Erro:** `{code, message}`; os códigos estão em `apps/desktop/src-tauri/src/error.rs`. Argumento ausente ou de tipo errado chega como **string** do Tauri.
- **Eventos:** `kage://core-event`, `kage://session-state` e `kage://core-events-lost` (`{missed}`: releia tudo).
- **Ao abrir:** ouça os eventos primeiro, depois chame `get_session_state`; com `not_ready`, espere `kage://session-state`.
- Uma sessão interrompida pode virar `recovered` com o app aberto, **sem evento**: releia a lista ao focar a janela.
- Mostrar a janela e pedir permissões só pelo menu. Um comando novo entra em `ipc.rs`, `main.rs`, `build.rs` e `capabilities/default.json`; um teste confere os quatro.
- Trocar o `frontendDist` (`../ui/static`, página provisória) e **filtrar a navegação da WebView**: hoje um link nas notas pode tirar a janela da interface.

**T50 (legenda):** ✅ integrada em 2026-12-30. A regra está em `caption.rs` (Rust, relógio injetado) e o desenho em `CaptionView.swift`; o `WindowGuard` conta a janela e o HUD.

**T49 (janela):** ✅ integrada em 2026-12-30. O app só compila com `apps/desktop/ui/dist` gerado: `just lint-desktop` e `just test-desktop` já o geram, e o bundle da T51 precisa rodar `just build-ui` antes. Ao sair, o app pede à interface que salve as notas (`kage://closing`), e ela responde com `notes_settled`, em até 2 s. Um comando que precise funcionar durante a saída usa `core_for_notes()`; os outros, `core()`.

**T51 (bundle):** o binário se chama `kage-koe-desktop`; decidir se o nome final é `KageKoe` (o instalador lê o nome do bundle e procura os dois). Só há `icons/icon.png`, sem `.icns`. O roteiro de aceite junta os da T47, da T48, da T49 e da T50.

## 4. Decisões do mantenedor

| # | Decisão | Bloqueia | Recomendação |
|---|---|---|---|
| 1 | **Janela da legenda (HUD):** `NSPanel` nativo em Swift ou `tauri-nspanel` | T48 e T50 | ✅ **Decidido em 2026-12-28: nativo em Swift.** A legenda é só texto; evita uma dependência nova e a troca de classe da janela do Tauri, que a RFC 01 §3.4.1 chama de insegura. Custo: essa janela é desenhada em Swift, não em React |
| 2 | **Identidade das CLIs nas permissões:** identificadores separados ou tudo dentro do app | nada | **Separados, como hoje**, assinados com o mesmo certificado. No uso diário só o app pede permissão; a CLI pede a dela uma vez |
| 3 | **Dependências novas:** Tauri 2 e o plugin de atalhos globais, um leitor de TOML, e no `ui` React, Vite, TypeScript e os pacotes do Tauri | T46, T47 e T49 | ✅ **Aprovadas:** Tauri em 2026-12-29; interface em 2026-12-30, **sem Tiptap** (versões na ficha da T49) |
| 4 | **Reconstruir o tap ocioso:** desligar por padrão | nada | Decidir depois de algumas semanas de uso |

## 5. O que só o mantenedor faz

- Rodar `scripts/setup-macos-codesign.sh` uma vez ([`como-testar.md` §2w](como-testar.md)). Já pode; o app só precisa disso na T51.
- Rodar `just install-macos`, que pede a senha de administrador.
- Conceder as permissões de microfone, áudio do sistema e fala na primeira abertura.
- Aceite: reinstalar e confirmar que nada é pedido de novo; gravar com headset; esconder as janelas gravando; compartilhar a tela numa chamada de teste; ver o worker do Whisper sair da memória.

## 6. Riscos conhecidos

- **Assinatura local e a ONNX Runtime (confirmado em 2026-12-30 com assinatura ad hoc).** Com Hardened Runtime e sem Team ID, o macOS recusa a `libonnxruntime.dylib`; com `disable-library-validation`, carrega. A T51 usa esse entitlement no app e no `kage-core`, que, de dentro do bundle, só carregam a biblioteca do próprio bundle. A alternativa, o Silero num processo separado, dispensaria a exceção e fica para depois, se fizer falta.
- **`sharingType = .none` não basta no macOS 15 ou mais novo** (RFC 01 §3.4.1): apps que usam `ScreenCaptureKit` ignoram a marca. A proteção real é manter as janelas escondidas. O aceite testa isso, não a marca.
- **Detecção de compartilhamento de tela é heurística** (nomes e camadas de janelas). Pode falhar com um app novo; `Cmd+Shift+H` é a garantia.
- **Headset como microfone põe o fone em modo de chamada** (som mono e qualidade menor). É consequência da decisão de 2026-12-24.
