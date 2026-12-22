// The diagram renderer a host opts into (`fenceRenderers={{ mermaid }}`): a ```mermaid fence
// drawn as its diagram, mermaid loading with the first one. An entry of its own, so a host that
// leaves diagrams out bundles none of mermaid.

import type { FenceRenderer } from "../context";

import { MermaidBlock } from "./mermaid-block";

export { MermaidBlock } from "./mermaid-block";

/**
 * Draws a ```mermaid fence as its diagram; one that would load something as it renders shows its
 * source and renders only on request.
 */
export const mermaid: FenceRenderer = fence => <MermaidBlock live={fence.live} source={fence.code} />;
