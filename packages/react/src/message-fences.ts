// The fences a model wrote in a reply, read by the parse the kit draws prose with.

import type { UiMessage } from "@coldsmirk/drawboy-core";
import type { Nodes, Root } from "mdast";

import remarkGfm from "remark-gfm";
import remarkParse from "remark-parse";
import { unified } from "unified";

/**
 * A fence as the model wrote it.
 */
export interface MessageFence {
  /**
   * The fence's language, lowercased; `null` where it names none.
   */
  language: string | null;
  code: string;
  /**
   * Its closing line is written. One without is still being written, or the reply was cut short in it: its
   * code may be a part of what the model meant.
   */
  closed: boolean;
}

/**
 * What every fence opens with, wherever it stands in its line.
 */
export const FENCE_MARKS = /`{3}|~{3}/;

const PARSER = unified().use(remarkParse).use(remarkGfm).freeze();

export function parseProse(markdown: string): Root {
  return PARSER.parse(markdown);
}

function sourceOf({ position }: Nodes, markdown: string): string {
  return markdown.slice(position?.start.offset, position?.end.offset);
}

function lineCount(text: string): number {
  return text === "" ? 0 : text.split(/\r\n|\n|\r/).length;
}

/**
 * A fence as it stands in the prose.
 */
export interface WrittenFence extends MessageFence {
  /**
   * There is no more of it than its opening line, which may say only a part of its language yet.
   */
  opening: boolean;
}

/**
 * The fence `node` is in `markdown`, or `null`: code may be only indented.
 */
export function fenceOf(node: Nodes, markdown: string): WrittenFence | null {
  const source = node.type === "code" ? sourceOf(node, markdown) : "";

  if (node.type !== "code" || source.search(FENCE_MARKS) !== 0) {
    return null;
  }

  return {
    language: node.lang?.toLowerCase() ?? null,
    code: node.value,
    // It ends on marks, which stand on a line of their own beside the opening one and the code's.
    closed: /[`~]{3}[\t ]*$/.test(source) && lineCount(source) > 1 + lineCount(node.value),
    opening: lineCount(source) === 1
  };
}

function fencesIn(node: Nodes, markdown: string): MessageFence[] {
  const fence = fenceOf(node, markdown);

  if (fence !== null) {
    const { opening: _opening, ...written } = fence;

    return [written];
  }

  return "children" in node ? node.children.flatMap(child => fencesIn(child, markdown)) : [];
}

/**
 * The fences in one assistant message's prose, in order, those the host hides among them: what a
 * host acts on that the model wrote in one.
 */
export function messageFences(message: UiMessage): MessageFence[] {
  if (message.role !== "assistant") {
    return [];
  }

  return message.parts.flatMap(part => part.type === "text" && FENCE_MARKS.test(part.text) ? fencesIn(parseProse(part.text), part.text) : []);
}
