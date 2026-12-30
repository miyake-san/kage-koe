# `apps/desktop`: a casca do app (Tauri v2, macOS)

Um ícone na barra de menus, três atalhos globais e uma janela que nasce escondida, em volta do ator de sessão de `kage-core-cli`. Áudio, transcrição e armazenamento ficam em `crates/core/*`.

O app está **fora do workspace** da raiz e tem o próprio `Cargo.lock`: assim o CI do Linux não precisa do WebKitGTK. Os comandos do Cargo levam `--manifest-path apps/desktop/src-tauri/Cargo.toml`, ou use `just lint-desktop` e `just test-desktop`. Compilar e testar não abre janela, não pede permissão e não toca em `~/Meetings`; **abrir o app** faz as três coisas.

## Montar e instalar

`just build-macos` monta o `KageKoe.app` em `src-tauri/target/release/bundle/macos`, sem assinar. `just install-macos` assina com o certificado local e instala em `/Applications`; ele pede a senha de administrador e exige o certificado criado uma vez por `just setup-macos-codesign`.

| No bundle (`Contents/`) | O que é |
|---|---|
| `MacOS/KageKoe` | O app, em modo de produção, com a interface embutida |
| `MacOS/kage-core`, `MacOS/kage` | As CLIs; o instalador cria os links em `/usr/local/bin` |
| `Helpers/kage-worker-stt` | O worker do Whisper |
| `Frameworks/libonnxruntime.dylib`, `Resources/silero_vad.onnx` | O detector de fala |

- **O build não baixa a ONNX Runtime nem o modelo.** Eles vêm do workspace onde o `scripts/fetch-vad-assets.sh` os deixou (`~/kage-teste`, ou `just build-macos <pasta>`), e o SHA-256 de cada um está fixado em `scripts/lib/macos-bundle.sh`.
- **A biblioteca é só a do bundle.** O app e o `kage-core` são assinados com `disable-library-validation`, porque o certificado local não tem Team ID, e uma biblioteca carregada por eles herda a permissão do microfone. Por isso eles ignoram `ORT_DYLIB_PATH`, `config.toml` e `_system/` para a ONNX Runtime, com um aviso por processo (`kage-core-cli/src/bundle.rs`), e só carregam a do bundle se ela e cada pasta dela, até o `.app`, forem do root, sem escrita para mais ninguém e no volume de `/Applications` (`library_trust.rs`). É como o `just install-macos` deixa o app: fora dele, inclusive no bundle recém-montado, vale o detector por energia. O modelo ainda pode ser trocado: não é código.
- **O worker também é só o do bundle.** O `kage-core` do app ignora `KAGE_WORKER_STT`, com aviso, e recusa `--worker`.
- **O que isso não impede.** Quem já é administrador, ou altera o bundle antes ou durante a instalação. E um programa do seu usuário que use a chave `KageKoe Local Dev`: o `setup-macos-codesign.sh` a libera ao `codesign`, que qualquer programa pode chamar, então ele pode assinar um executável próprio com a mesma identidade do app e herdar as permissões dele.
- **Se a biblioteca não carregar**, a gravação segue com o detector por energia. `kage-core doctor` diz se ela carregou e de onde veio, sem pedir permissão.
- `just test-bundle` assina uma cópia temporária do bundle sem usar o Keychain. Prova que o `kage-core` recusa a biblioteca dessa cópia, que o macOS só a aceita com o entitlement, e que o worker responde. O Silero em uso só se vê no app instalado, com `kage-core doctor`. `just test-scripts` testa os scripts.

## Atalhos

| Atalho | O que faz |
|---|---|
| `⌘⇧R` | Inicia ou para a gravação |
| `⌘⇧M` | Marca o instante atual; sem gravação, nada |
| `⌘⇧H` | Esconde todas as janelas; a gravação continua |

## Onde está cada coisa (`src-tauri/src`)

| Arquivo | Papel |
|---|---|
| `main.rs` | Liga as peças ao Tauri |
| `desktop.rs` | Estado do app, abertura do Core, ações do menu e dos atalhos, saída |
| `sessions.rs` | O Core aberto: iniciar, parar, marcar, listar, buscar, salvar notas |
| `exit.rs`, `signals.rs` | Quando o app pode sair, e o prazo para a gravação fechar |
| `last_notes.rs` | O que ainda pode ser salvo nas notas durante a saída, e até quando |
| `caption.rs` | A regra da legenda ao vivo: eventos e tempo viram o texto do painel |
| `windows.rs`, `stealth.rs` | O porteiro da janela e da legenda, e a ponte Swift `KageMacStealth` |
| `menu.rs`, `tray.rs` | O que o menu mostra, e o menu e o ícone de verdade |
| `ipc.rs`, `input.rs`, `error.rs`, `events.rs` | Comandos, limites das entradas, erros e eventos da interface |
| `navigation.rs` | Prende a janela à interface embutida |
| `permissions.rs`, `shortcuts.rs` | Permissões do macOS e atalhos globais |

## Legenda ao vivo

"Mostrar legenda", no menu, abre um painel pequeno na parte de baixo da tela, que não recebe foco nem cliques. É o único jeito de ele aparecer: não abre ao gravar nem volta sozinho depois de escondido.

- Uma faixa para "Você" (microfone) e outra para "Reunião" (áudio do sistema), com duas linhas cada. A frase em andamento fica em itálico e termina em reticências; a pronta fica reta.
- As frases prontas somem 8 segundos depois da última, se ninguém continuar falando naquele canal. Os avisos ficam 12 segundos na linha de baixo; o de "nenhum som", até o canal voltar a ter fala.
- Só uma fala é reconhecida por vez. Com os dois lados falando juntos, um deles aparece com atraso, às vezes só com a frase pronta.
- O texto some do painel e da memória da legenda no fim da sessão, e do painel ao escondê-lo. Ele é desenhado, sem ficar na árvore de acessibilidade: o VoiceOver não o lê.

O texto e os tempos são decididos em `caption.rs`; `CaptionView.swift` só desenha. Para ver o desenho sem abrir o app, rode os testes da ponte com `KAGE_HUD_PNG_DIR` apontando para uma pasta: eles gravam imagens de exemplo nela.

## Discrição

- `LSUIElement` e `ActivationPolicy::Accessory`: fora do Dock e do Cmd+Tab.
- O ícone é igual gravando ou não. O estado só aparece dentro do menu, e o app não envia notificações.
- A janela e a legenda só aparecem protegidas contra captura, e não aparecem se a tela parecer compartilhada. Se um compartilhamento começar, tudo é escondido e nada volta sozinho.

## Saída

"Sair", `⌘Q` e `SIGTERM` (o que o `install-macos.sh` manda) esperam a gravação fechar, por até 2 minutos, com o app escondido. Pedir de novo não corta a espera. O instalador espera só 10 segundos: se a gravação demorar mais para fechar, ele desiste sem forçar, e o app sai sozinho depois. No encerramento de sessão do macOS o app também espera, mas bloqueando a thread principal, porque o Tauri 2.13 não deixa adiar esse fim; o macOS pode desistir antes. "Forçar encerrar" não espera nada: a gravação é recuperada na próxima abertura.

A ordem da saída:

1. Todo comando passa a ser recusado, menos salvar notas e reler uma sessão.
2. As janelas somem.
3. A gravação começa a fechar, em outra thread.
4. A interface é avisada e salva as notas pendentes. Ela tem 2 segundos, contados do passo 1 e em paralelo com a gravação; se responder antes, a espera acaba antes. Depois disso, tudo é recusado.
5. Com a gravação fechada, os salvamentos já aceitos terminam e o processo sai.

Nada é sobrescrito: um conflito nas notas fica sem salvar, e esse texto se perde (veja [`ui/README.md`](ui/README.md#notas)). No encerramento de sessão do macOS o passo 4 não existe, porque a thread principal está ocupada esperando.

Uma gravação interrompida há menos de 30 segundos ainda parece ativa. Se o app abrir antes disso, ele tenta de novo a cada 35 segundos, até três vezes, sem precisar reabrir; se não der, avisa no menu.

## O que a interface pode fazer

- Só os comandos de `ipc.rs` e ouvir eventos. Um comando novo entra em `ipc.rs`, `main.rs`, `build.rs` e `capabilities/default.json`; um teste confere os quatro.
- `permissions/autogenerated/` é gerado pelo `build.rs` e versionado.
- O áudio de uma sessão só é liberado para a WebView (`asset:`) depois de um `get_session_detail` dela.
- A janela só navega dentro da interface embutida (`navigation.rs`): endereços de fora, janelas novas e arquivos soltos nela são recusados.

A interface fica em [`ui/`](ui/README.md) e é compilada antes do app; as duas receitas acima já fazem isso.
