// Streaming markdown re-parses on every token tick, and the remark pipeline is the expensive
// part. Splitting the text into top-level blocks first — with marked's lexer, an order of
// magnitude cheaper — lets each block render through its own memoized subtree: settled blocks
// never re-enter remark; only the growing tail block does (streamdown's proven architecture).

import { Lexer } from "marked";

/**
 * A footnote reference or definition anywhere in the document. mdast resolves references
 * against definitions document-wide, so a split would render orphaned `[^1]` literally.
 */
const FOOTNOTE = /\[\^[^\s\]]+\]/;

function countDoubleDollars(text: string): number {
  return text.match(/\$\$/g)?.length ?? 0;
}

/**
 * Top-level markdown blocks whose concatenation reproduces `markdown`. Each block parses
 * correctly in isolation: display math that marked (which knows no math) split at a blank
 * line is reunited, and documents with footnotes or link reference definitions — both resolve
 * document-wide — stay whole.
 */
export function splitMarkdownBlocks(markdown: string): string[] {
  if (FOOTNOTE.test(markdown)) {
    return [markdown];
  }

  const blocks: string[] = [];
  // Each block's last lexer token type: the $$ merge must not fire on a code fence whose
  // source legitimately contains lone $$ (shell, awk).
  const lastTypes: string[] = [];

  const tokens = Lexer.lex(markdown, { gfm: true });

  // `[text][ref]` resolves against a definition anywhere in the document.
  if (tokens.some(token => token.type === "def")) {
    return [markdown];
  }

  for (const token of tokens) {
    const at = blocks.length - 1;

    // Blank-line runs render nothing on their own — they belong to the preceding block.
    if (token.type === "space" && at >= 0) {
      blocks[at] += token.raw;
      continue;
    }

    // An odd $$ count means the previous block opened display math that lexed as a plain
    // paragraph and was cut at a blank line — merge until the closing $$ arrives.
    if (at >= 0 && lastTypes[at] !== "code" && countDoubleDollars(blocks[at]!) % 2 === 1) {
      blocks[at] += token.raw;
      lastTypes[at] = token.type;
      continue;
    }

    blocks.push(token.raw);
    lastTypes.push(token.type);
  }

  return blocks;
}
