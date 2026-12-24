import { fileURLToPath } from "node:url";

import { defineConfig } from "vitest/config";

const fromHere = (path: string): string => fileURLToPath(new URL(path, import.meta.url));

export default defineConfig({
  resolve: {
    // Resolve workspace packages to their TypeScript sources so tests run against source
    // (fast, no build step) and share a single React instance.
    alias: {
      "@coldsmirk/drawboy-core": fromHere("./packages/core/src/index.ts"),
      // A key matches its subpaths too, so a longer one stands before the shorter it extends.
      "@coldsmirk/drawboy-react/fences": fromHere("./packages/react/src/fences.ts"),
      "@coldsmirk/drawboy-react/mantine/html": fromHere("./packages/react/src/mantine/html.tsx"),
      "@coldsmirk/drawboy-react/mantine/mermaid": fromHere("./packages/react/src/mantine/mermaid.tsx"),
      "@coldsmirk/drawboy-react/mantine": fromHere("./packages/react/src/mantine/index.ts"),
      "@coldsmirk/drawboy-react/math": fromHere("./packages/react/src/math.ts"),
      "@coldsmirk/drawboy-react": fromHere("./packages/react/src/index.ts")
    }
  },
  test: {
    // A test that takes longer hangs. Vitest's own bound is five seconds, which drawing the whole kit for
    // the first time takes on a machine busy with something else.
    testTimeout: 30_000,
    projects: [
      {
        extends: true,
        test: {
          name: "packages",
          globals: true,
          environment: "jsdom",
          setupFiles: ["./vitest.setup.ts"],
          include: ["packages/*/src/**/*.test.{ts,tsx}"],
          clearMocks: true,
          // A stylesheet a component imports is left empty, and one a test reads as text is not.
          css: { include: /\.css\?raw$/ }
        }
      },
      {
        extends: true,
        test: {
          name: "scripts",
          globals: true,
          environment: "node",
          include: ["scripts/**/*.test.ts"],
          clearMocks: true
        }
      }
    ]
  }
});
