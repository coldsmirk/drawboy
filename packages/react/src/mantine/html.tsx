// The preview a host opts into (`fenceRenderers={{ html }}`): an ```html fence run on request in
// a sandboxed frame. An entry of its own, so a host whose policy allows no frame bundles none of
// it.

import type { FenceRenderer } from "../context";

import { HtmlBlock } from "./html-block";

export { HtmlBlock } from "./html-block";

/**
 * Shows an ```html fence as code, with a preview run on request, sandboxed — no access to the
 * page, no fetches.
 */
export const html: FenceRenderer = fence => <HtmlBlock code={fence.code} live={fence.live} />;
