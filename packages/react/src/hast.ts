// The hast shape the markdown pipeline's own rehype plugins walk: an element's tag, properties
// and children, and nothing of unified's types (this package adds no unified dependency).

/**
 * A node of the HTML syntax tree, as the rehype plugins read and rewrite it.
 */
export interface HastNode {
  type: string;
  tagName?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
}
