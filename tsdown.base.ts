import type { UserConfig } from "tsdown";

/**
 * The build policy shared by every published package — composed by each package's
 * `tsdown.config.ts` so a policy change is one edit, not drifting copies.
 */
export const baseBuildConfig = {
  entry: ["src/index.ts"],
  // ESM only. These packages target browser bundlers, and a CJS twin buys nothing but hazards:
  // the client store's module-level state would exist twice in a process that reached both
  // entries.
  format: ["esm"],
  dts: true,
  // Honour package.json "type": "module" for the output extension (index.js / index.d.ts)
  // instead of tsdown's default node-platform .mjs / .d.mts.
  fixedExtension: false,
  // Keep the output readable but strip every comment (rolldown always drops plain comments;
  // this drops JSDoc/legal too, keeping only @__PURE__-style annotations for consumers'
  // tree-shaking). API docs live in the emitted .d.ts, which keeps its doc comments.
  outputOptions: {
    comments: {
      annotation: true,
      jsdoc: false,
      legal: false
    }
  }
} satisfies UserConfig;
