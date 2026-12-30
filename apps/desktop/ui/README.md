# Interface (`apps/desktop/ui`)

A janela principal do app: sessões, busca, transcrição com áudio, notas e gravação. React e TypeScript, compilados pelo Vite para `dist/`, que o Tauri embute no app.

Precisa do Node 22.12+, 24 ou 26+. As versões das dependências são exatas, e as receitas instalam com `npm ci`:

| Comando | O que faz |
|---|---|
| `just lint-ui` | Confere os tipos |
| `just test-ui` | Roda os testes, em Node, sem navegador |
| `just build-ui` | Gera `dist/`; `just lint-desktop` e `just test-desktop` já chamam |

`dist/` não é versionado. Sem ele, o app não compila.

## Onde está cada coisa

| Pasta | Papel |
|---|---|
| `src/ipc/` | Os tipos e as chamadas ao app. Só aqui se importa `@tauri-apps/api` |
| `src/core/` | As regras, sem React nem DOM: estado do app, notas, transcrição, textos e erros |
| `src/ui/` | Os componentes, que só desenham o estado e repassam ações |
| `src/window.ts` | Foco, perda de foco, soltar arquivos e menu de contexto |
| `tests/` | Testes das regras e do HTML gerado, com relógio e respostas controlados |
| `dev/` | Página com dados inventados; não entra no app |

## Notas

- São salvas 500 ms depois da última tecla, no máximo a cada 2 s durante a digitação, e na hora ao trocar de sessão ou perder o foco. Nunca há dois salvamentos da mesma sessão ao mesmo tempo.
- Cada salvamento leva o SHA do texto lido. Se o arquivo mudou por fora, nada é sobrescrito: a janela mostra as duas versões e espera a escolha.
- Um erro não descarta o texto: ele fica na janela, e o app tenta de novo. Se o salvamento falhou depois de gravar o arquivo, desfazer a mudança na janela também a desfaz no disco. Se `notes.md` existe e não pôde ser lido, o campo fica bloqueado.
- Ao sair do app (menu, `⌘Q` ou `SIGTERM`), ele manda `kage://closing`; a janela salva tudo o que falta e responde com `notes_settled`. O app espera isso por até 2 segundos.
- **O que ainda se perde ao sair:** o texto de um conflito sem escolha, o que o disco recusou e o que não coube nos 2 segundos. Escolha ou copie antes de sair. No encerramento de sessão do macOS, só terminam os salvamentos já aceitos; ao forçar o encerramento, nem esses.

## Segurança

- Título, fala, nota e trecho de busca são sempre texto, nunca HTML. Nada de `dangerouslySetInnerHTML`, `eval`, estilo embutido, endereço remoto ou `localStorage`, e nada de conversa no console.
- A CSP de `src-tauri/tauri.conf.json` não muda por causa da interface. Um teste do app confere que o build cabe nela e não tem dados inventados.

## Ver sem abrir o app

`npm run dev` nesta pasta e `http://127.0.0.1:5173/dev/` no navegador. O endereço só responde nesta máquina, e o app não o usa.
