/** O tempo, injetado para os testes. */
export interface Clock {
  now(): number;
  /** Devolve como cancelar. */
  after(ms: number, run: () => void): () => void;
}

export const systemClock: Clock = {
  now: () => Date.now(),
  after(ms, run) {
    const id = setTimeout(run, ms);
    return () => clearTimeout(id);
  },
};
