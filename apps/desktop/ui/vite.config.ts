import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// O build que vai dentro do app. A CSP só aceita arquivos próprios: nada de script embutido no HTML
// nem de recurso em `data:`. Os dados falsos ficam em `dev/`, fora daqui.
export default defineConfig({
  plugins: [react()],
  build: {
    // O WebKit do macOS 14.2, o mais antigo aceito.
    target: "safari17",
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
  },
  test: {
    environment: "node",
    include: ["tests/**/*.test.{ts,tsx}"],
  },
});
