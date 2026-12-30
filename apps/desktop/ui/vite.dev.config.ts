import { readFileSync } from "node:fs";
import type { IncomingMessage, ServerResponse } from "node:http";

import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

// Só para olhar a interface num navegador, com dados inventados: `npm run dev` e abrir
// http://127.0.0.1:5173/dev/. O app nunca usa este arquivo.
//
// `vite build --config vite.dev.config.ts` seguido de `vite preview` com a mesma configuração serve a
// interface com a CSP do app, mais apertada em `style-src`: o Tauri põe um nonce ali, e com ele o
// `'unsafe-inline'` deixa de valer. A única troca é a origem do áudio, que aqui não é `asset:`.
const conf = JSON.parse(
  readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"),
);
const csp = (conf.app.security.csp as string)
  .replace("media-src asset:", "media-src 'self'")
  .replace(" 'unsafe-inline'", "");

const RATE = 8_000;
const SECONDS = 3 * 3_600;

/** Três horas de silêncio em `/dev-audio.wav`, com `Range`, como o `asset:` do Tauri. */
function silence(req: IncomingMessage, res: ServerResponse): void {
  const size = 44 + RATE * SECONDS;
  const header = Buffer.alloc(44);
  header.write("RIFF", 0);
  header.writeUInt32LE(size - 8, 4);
  header.write("WAVEfmt ", 8);
  header.writeUInt32LE(16, 16);
  header.writeUInt16LE(1, 20);
  header.writeUInt16LE(1, 22);
  header.writeUInt32LE(RATE, 24);
  header.writeUInt32LE(RATE, 28);
  header.writeUInt16LE(1, 32);
  header.writeUInt16LE(8, 34);
  header.write("data", 36);
  header.writeUInt32LE(size - 44, 40);

  const [, from = "0", to = ""] = /^bytes=(\d+)-(\d*)$/.exec(req.headers.range ?? "") ?? [];
  const start = Math.min(Number(from), size - 1);
  const end = Math.min(to ? Number(to) : size - 1, start + 1_000_000, size - 1);
  const body = Buffer.alloc(end - start + 1, 128);
  if (start < 44) header.copy(body, 0, start);
  res.writeHead(206, {
    "Content-Type": "audio/wav",
    "Accept-Ranges": "bytes",
    "Content-Length": body.length,
    "Content-Range": `bytes ${start}-${end}/${size}`,
  });
  res.end(body);
}

const fakeAudio: Plugin = {
  name: "audio-falso",
  configureServer: (server) => void server.middlewares.use("/dev-audio.wav", silence),
  configurePreviewServer: (server) => void server.middlewares.use("/dev-audio.wav", silence),
};

export default defineConfig({
  plugins: [react(), fakeAudio],
  server: { host: "127.0.0.1", port: 5173, strictPort: true },
  preview: {
    host: "127.0.0.1",
    port: 4173,
    strictPort: true,
    headers: { "Content-Security-Policy": csp },
  },
  build: {
    outDir: "dist-dev",
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    rollupOptions: { input: "dev/index.html" },
  },
});
