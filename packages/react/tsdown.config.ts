import { defineConfig } from "tsdown";

import { baseBuildConfig } from "../../tsdown.base.ts";

export default defineConfig({
  ...baseBuildConfig,
  // Every export is client-only (components, hooks, context): mark the bundle so RSC bundlers
  // accept it without a consumer-side "use client" wrapper. The second line preserves the
  // icon-path attribution (MIT requires the notice in copies) — the source comment in icons.tsx
  // does not survive bundling.
  banner: {
    js: "\"use client\";\n/*! Icon paths from @tabler/icons-react v3.44.0 — MIT License, © Paweł Kuna */"
  },
  // Ship the stylesheet verbatim; the consumer imports "@coldsmirk/drawboy-react/styles.css".
  copy: [{ from: "src/styles.css", to: "dist" }]
});
