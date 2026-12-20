// The math a host opts into (`markdown={{ math }}`, with `@coldsmirk/drawboy-react/math.css`):
// `$$…$$` read as a formula — single dollars stay currency — and rendered by KaTeX, which loads
// with the first formula. An entry of its own, so a host that leaves math out bundles none of it.

import type { MarkdownMath, PluggableList } from "./context";

import remarkMath from "remark-math";

import { rehypeScrollDisplayMath } from "./math-display";

let rendering: PluggableList | null = null;
let loading: Promise<PluggableList> | null = null;

function load(): Promise<PluggableList> {
  loading ??= import("rehype-katex").then(
    module => {
      rendering = [module.default, rehypeScrollDisplayMath];

      return rendering;
    },
    (error: unknown) => {
      // A failed download may succeed later: do not cache the failure.
      loading = null;
      throw error;
    }
  );

  return loading;
}

/**
 * Math between `$$` delimiters, rendered by KaTeX: `$5 to $10` is currency, not a formula.
 */
export const math: MarkdownMath = Object.freeze<MarkdownMath>({
  remarkPlugins: [[remarkMath, { singleDollarTextMath: false }]],
  loaded: () => rendering,
  load
});
