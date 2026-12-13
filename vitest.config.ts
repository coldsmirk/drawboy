import { fileURLToPath } from "node:url";

import { defineConfig } from "vitest/config";

const fromHere = (path: string): string => fileURLToPath(new URL(path, import.meta.url));

export default defineConfig({
  resolve: {
    // Resolve workspace packages to their TypeScript sources so tests run against source
    // (fast, no build step) and share a single React instance.
    alias: {
      "@coldsmirk/drawboy-core": fromHere("./packages/core/src/index.ts"),
      "@coldsmirk/drawboy-react": fromHere("./packages/react/src/index.ts")
    }
  },
  test: {
    projects: [
      {
        extends: true,
        test: {
          name: "packages",
          globals: true,
          environment: "jsdom",
          setupFiles: ["./vitest.setup.ts"],
          include: ["packages/*/src/**/*.test.{ts,tsx}"],
          clearMocks: true
        }
      },
      {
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
