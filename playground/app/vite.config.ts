import react from "@vitejs/plugin-react";
import { defaultClientConditions, defineConfig } from "vite";

// The dev server proxies the assistant API and the scenario catalog to the playground host
// (cargo run -p drawboy-playground-host). Vite binds IPv6 — use http://localhost:5340, not
// 127.0.0.1.
export default defineConfig({
  plugins: [react()],
  // Workspace packages resolve to their TypeScript sources (the `source` export condition), as
  // they do for typecheck and tests: no build step before `dev`, and package edits hot-reload.
  resolve: { conditions: ["source", ...defaultClientConditions] },
  server: {
    port: 5340,
    strictPort: true,
    proxy: {
      "/assistant": "http://127.0.0.1:8940",
      "/playground": "http://127.0.0.1:8940",
      "/healthz": "http://127.0.0.1:8940"
    }
  }
});
