import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// The dev server proxies the assistant API to the example host (cargo run -p
// drawboy-minimal-host). Vite binds IPv6 — use http://localhost:5330, not 127.0.0.1.
export default defineConfig({
  plugins: [react()],
  server: {
    port: 5330,
    strictPort: true,
    proxy: {
      "/assistant": "http://127.0.0.1:8930",
      "/healthz": "http://127.0.0.1:8930"
    }
  }
});
