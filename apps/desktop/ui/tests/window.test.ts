import { expect, test } from "vitest";

import { watchWindow } from "../src/window";

/** Uma janela falsa e o que o app foi chamado a fazer, em ordem. */
function watched() {
  const document = Object.assign(new EventTarget(), { hidden: false });
  const window = Object.assign(new EventTarget(), {
    document,
    getSelection: () => ({ isCollapsed: true }),
  });
  const calls: string[] = [];
  watchWindow(
    { refresh: () => calls.push("reler"), notes: { flushAll: () => calls.push("salvar") } },
    window as unknown as Window,
  );
  return { window, document, calls };
}

test("ganhar o foco relê; perdê-lo salva as notas", () => {
  const { window, calls } = watched();
  expect(calls).toEqual([]);
  window.dispatchEvent(new Event("focus"));
  expect(calls).toEqual(["reler"]);
  window.dispatchEvent(new Event("blur"));
  expect(calls).toEqual(["reler", "salvar"]);
});

test("sumir da tela salva as notas; voltar não", () => {
  const { window, document, calls } = watched();
  document.dispatchEvent(new Event("visibilitychange"));
  expect(calls).toEqual([]);
  document.hidden = true;
  document.dispatchEvent(new Event("visibilitychange"));
  expect(calls).toEqual(["salvar"]);
  window.dispatchEvent(new Event("pagehide"));
  expect(calls).toEqual(["salvar", "salvar"]);
});

test("nada solto na janela é aberto", () => {
  const { window } = watched();
  for (const type of ["dragover", "drop"]) {
    const event = new Event(type, { cancelable: true });
    window.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  }
});
