import { defineConfig } from "tsdown";

import { baseBuildConfig } from "../../tsdown.base.ts";

export default defineConfig({
  ...baseBuildConfig,
  // What executes or fetches as it renders — diagrams, previews, math — is an entry of its own, so
  // a host bundles only the renderers it opts into.
  entry: {
    index: "src/index.ts",
    html: "src/html.tsx",
    math: "src/math.ts",
    mermaid: "src/mermaid.tsx"
  },
  // Every export is client-only (components, hooks, context): mark the bundle so RSC bundlers
  // accept it without a consumer-side "use client" wrapper. The second line preserves the
  // icon-path attribution (MIT requires the notice in copies) — the source comment in icons.tsx
  // does not survive bundling.
  banner: {
    js: "\"use client\";\n/*! Icon paths from @tabler/icons-react v3.44.0 — MIT License, © Paweł Kuna */"
  },
  // Ship the stylesheets verbatim; the consumer imports "@coldsmirk/drawboy-react/styles.css", and
  // "@coldsmirk/drawboy-react/math.css" with math.
  copy: [
    { from: "src/styles.css", to: "dist" },
    { from: "src/math.css", to: "dist" }
  ]
});
