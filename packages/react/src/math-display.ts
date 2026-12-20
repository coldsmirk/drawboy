// A display formula's wrapper: KaTeX renders a block formula as a `.katex-display` span, which
// this rehype plugin wraps in a `div` the markdown's `div` override pans inside a ScrollArea, so a
// wide formula never bursts a narrow panel.

import type { HastNode } from "./hast";

/**
 * The class of the wrapper the display-math plugin puts around a formula.
 */
export const DISPLAY_MATH = "drawboy-math-display";

function isDisplayMath(node: HastNode): boolean {
  const className = node.properties?.className;

  return node.tagName === "span" && Array.isArray(className) && className.includes("katex-display");
}

function wrapDisplayMath(node: HastNode): void {
  if (!node.children) {
    return;
  }

  node.children = node.children.map(child => {
    if (isDisplayMath(child)) {
      return {
        type: "element",
        tagName: "div",
        properties: { className: DISPLAY_MATH },
        children: [child]
      };
    }

    wrapDisplayMath(child);

    return child;
  });
}

/**
 * A rehype plugin, after KaTeX: each display formula in a wrapper the `div` override scrolls.
 */
export function rehypeScrollDisplayMath() {
  return wrapDisplayMath;
}
