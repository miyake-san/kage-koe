import type { App } from "./core/app";

/** Liga os eventos da janela ao app. */
export function watchWindow(
  app: { refresh(): void; notes: Pick<App["notes"], "flushAll"> },
  window: Window = globalThis.window,
  document: Document = window.document,
): void {
  const save = () => app.notes.flushAll();
  window.addEventListener("focus", () => app.refresh());
  // Esconder a janela tira o foco dela: é a última chance de salvar antes de o app sair.
  window.addEventListener("blur", save);
  window.addEventListener("pagehide", save);
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) save();
  });

  // O Rust já recusa arquivos arrastados; aqui, o que vier de dentro da própria página.
  for (const type of ["dragover", "drop"]) {
    window.addEventListener(type, (event) => event.preventDefault());
  }
  // O menu de contexto do WebKit oferece "Recarregar", que jogaria fora um texto em conflito. Ele só
  // fica onde serve para copiar ou colar.
  window.addEventListener("contextmenu", (event) => {
    const editing = event.target instanceof Element && event.target.closest("textarea, input");
    const selecting = !(window.getSelection()?.isCollapsed ?? true);
    if (!editing && !selecting) event.preventDefault();
  });
}
