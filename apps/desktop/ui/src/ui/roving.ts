import { useState, type FocusEvent, type KeyboardEvent } from "react";

/**
 * Uma lista longa é uma parada só do Tab; dentro dela, as setas andam. `current` é a parada enquanto o
 * usuário não escolher outra. Os botões levam `data-roving` com a posição.
 */
export function useRoving(current: number, count: number) {
  const [chosen, setChosen] = useState<number | null>(null);
  const stop = Math.min(chosen ?? Math.max(0, current), count - 1);

  const go = (list: HTMLElement, to: number) =>
    list.querySelector<HTMLElement>(`[data-roving="${to}"]`)?.focus();

  return {
    stop,
    list: {
      onFocus(event: FocusEvent<HTMLElement>) {
        const at = event.target.dataset.roving;
        if (at !== undefined) setChosen(Number(at));
      },
      onBlur(event: FocusEvent<HTMLElement>) {
        if (!event.currentTarget.contains(event.relatedTarget)) setChosen(null);
      },
      onKeyDown(event: KeyboardEvent<HTMLElement>) {
        const at = (event.target as HTMLElement).dataset.roving;
        if (at === undefined || event.metaKey || event.ctrlKey || event.altKey) return;
        const to = {
          ArrowDown: Number(at) + 1,
          ArrowUp: Number(at) - 1,
          Home: 0,
          End: count - 1,
        }[event.key];
        if (to === undefined) return;
        event.preventDefault();
        go(event.currentTarget, Math.min(Math.max(to, 0), count - 1));
      },
    },
  };
}
