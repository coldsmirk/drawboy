import react from "@vitejs/plugin-react";
import { defaultClientConditions, defineConfig } from "vite";

// The dev server proxies the assistant API to the example host (cargo run -p
// drawboy-minimal-host). Vite binds IPv6 — use http://localhost:5330, not 127.0.0.1.
export default defineConfig({
  plugins: [react()],
  // Workspace packages resolve to their TypeScript sources (the `source` export condition), as
  // they do for typecheck and tests: no build step before `dev`, and package edits hot-reload.
  resolve: { conditions: ["source", ...defaultClientConditions] },
  server: {
    port: 5330,
    strictPort: true,
    proxy: {
      "/assistant": "http://127.0.0.1:8930",
      "/healthz": "http://127.0.0.1:8930"
    }
  }
});
