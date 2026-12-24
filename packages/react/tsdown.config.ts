import { defineConfig } from "tsdown";

import { baseBuildConfig } from "../../tsdown.base.ts";

export default defineConfig({
  ...baseBuildConfig,
  // The main entry needs no component library; the kit drawn with Mantine stands under /mantine.
  // What executes or fetches as it renders — diagrams, previews, math — is an entry of its own, and
  // so is what reads Markdown, so a host bundles only what it opts into. A module two entries reach is
  // emitted once, so every entry reads the one provider's contexts.
  entry: {
    index: "src/index.ts",
    fences: "src/fences.ts",
    math: "src/math.ts",
    "mantine/index": "src/mantine/index.ts",
    "mantine/html": "src/mantine/html.tsx",
    "mantine/mermaid": "src/mantine/mermaid.tsx"
  },
  // Every export is client-only (components, hooks, context): mark the bundle so RSC bundlers
  // accept it without a consumer-side "use client" wrapper. The second line preserves the
  // icon-path attribution (MIT requires the notice in copies) — the source comment in icons.tsx
  // does not survive bundling.
  banner: {
    js: "\"use client\";\n/*! Icon paths from @tabler/icons-react v3.44.0 — MIT License, © Paweł Kuna */"
  },
  // Ship the stylesheets verbatim; the consumer imports
  // "@coldsmirk/drawboy-react/mantine/styles.css" with the kit, and
  // "@coldsmirk/drawboy-react/math.css" with math.
  copy: [
    { from: "src/mantine/styles.css", to: "dist/mantine" },
    { from: "src/math.css", to: "dist" }
  ]
});
