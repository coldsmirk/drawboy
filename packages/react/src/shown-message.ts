// A reply as its reader is shown it: without the fences the model wrote for the host (`"hidden"` among
// its `fenceRenderers`). They are taken out of the message before anything is made of it, so that what
// is drawn, what is copied, and whether the reply is seen to be at work all go by one text.

import type { UiMessage } from "@coldsmirk/drawboy-core";
import type { Nodes } from "mdast";

import type { AssistantUiConfig, FenceRenderers } from "./context";

import { splitMarkdownBlocks } from "./markdown-blocks";
import { FENCE_MARKS, fenceOf, parseProse } from "./message-fences";

/**
 * A block of prose, and the languages of the fences hidden in it.
 */
interface Block {
  source: string;
  hidden: readonly string[];
}

/**
 * Whether `node` is a fence the host hides, or a list item, a list or a quote that holds nothing else. One
 * the reply ends in the opening line of is taken for whichever language it may come to name.
 */
function isHidden(node: Nodes, block: Block): boolean {
  const fence = fenceOf(node, block.source);

  if (fence !== null) {
    const { language, opening } = fence;

    return block.hidden.some(name => opening ? name.startsWith(language ?? "") : name === language);
  }

  return "children" in node && node.children.length > 0 && node.children.every(child => isHidden(child, block));
}

function holdsHidden(node: Nodes, block: Block): boolean {
  return isHidden(node, block) || ("children" in node && node.children.some(child => holdsHidden(child, block)));
}

/**
 * Whether what `node` ends on is hidden.
 */
function endsHidden(node: Nodes, block: Block): boolean {
  const last: Nodes | undefined = "children" in node ? node.children.at(-1) : undefined;

  return isHidden(node, block) || (last !== undefined && endsHidden(last, block));
}

/**
 * What a part of the source gives way to.
 */
interface Edit {
  from: number | undefined;
  to: number | undefined;
  text: string;
}

/**
 * What parts `child` from the one before it, once what stood between them is gone: a blank line, or two
 * paragraphs would be one, but for the items of a list that has none. Each line begins as `child`'s does, with
 * the marks of the quotes and the indentation of the items it stands in.
 */
function partingBefore(child: Nodes, parent: Nodes, { source }: Block): string {
  const { offset = 0, column = 1 } = child.position?.start ?? {};
  const line = source.slice(offset - column + 1, offset);
  const tight = parent.type === "list" && parent.spread !== true;

  return `${tight ? "" : `\n${line.trimEnd()}`}\n${line}`;
}

/**
 * What takes the hidden out of `node`, which holds more than that, in the order of the source. The mark of a
 * list item or a quote goes before the first of its children that is left.
 */
function editsOf(node: Nodes, block: Block): Edit[] {
  if (!("children" in node) || !holdsHidden(node, block)) {
    return [];
  }

  const { children } = node;
  const edits: Edit[] = [];
  let left: Nodes | null = null;
  let parted = false;

  for (const child of children) {
    if (isHidden(child, block)) {
      parted = true;
      continue;
    }

    if (parted) {
      edits.push({
        from: left === null ? children[0]?.position?.start.offset : left.position?.end.offset,
        to: child.position?.start.offset,
        text: left === null ? "" : partingBefore(child, node, block)
      });
    }

    edits.push(...editsOf(child, block));
    left = child;
    parted = endsHidden(child, block);
  }

  return parted
    ? [
        ...edits,
        {
          from: left?.position?.end.offset,
          to: children.at(-1)?.position?.end.offset,
          text: ""
        }
      ]
    : edits;
}

function shownBlock(block: Block): string {
  const root = parseProse(block.source);

  if (isHidden(root, block)) {
    return "";
  }

  let shown = "";
  let at: number | undefined = 0;

  for (const {
    from,
    to,
    text
  } of editsOf(root, block)) {
    shown += block.source.slice(at, from) + text;
    at = to;
  }

  return shown + block.source.slice(at);
}

function shownProse(markdown: string, fenceRenderers: FenceRenderers): string {
  const hidden = Object.keys(fenceRenderers).filter(language => fenceRenderers[language] === "hidden");
  const mayHold = (text: string): boolean => FENCE_MARKS.test(text)
    && (FENCE_MARKS.test(text.slice(text.lastIndexOf("\n") + 1)) || hidden.some(language => text.toLowerCase().includes(language)));

  if (hidden.length === 0 || !mayHold(markdown)) {
    return markdown;
  }

  // Of a long reply only the blocks that may hold one are parsed, since it is asked again at every token.
  const blocks = splitMarkdownBlocks(markdown).map(source => {
    return { source, shown: mayHold(source) ? shownBlock({ source, hidden }) : source };
  });

  if (blocks.every(({ source, shown }) => shown === source)) {
    return markdown;
  }

  let prose = "";
  let parted = false;

  for (const { source, shown } of blocks) {
    if (shown !== "") {
      prose += (parted && prose !== "" ? "\n\n" : "") + shown;
    }

    parted = shown !== source;
    prose = parted ? prose.trimEnd() : prose;
  }

  return prose;
}

/**
 * `message` as its reader is shown it: without the fences the host hides, which `messageFences` reads of
 * the message itself. Whoever draws a message or copies it takes this one, as the kit does:
 * `transcriptBlocks(shownMessage(message, ui).parts, ui)`, `messageText(shownMessage(message, ui))`. A part
 * nothing is taken out of is the same part.
 */
export function shownMessage<Message extends UiMessage>(message: Message, { fenceRenderers }: Pick<AssistantUiConfig, "fenceRenderers">): Message {
  if (message.role !== "assistant") {
    return message;
  }

  const parts = message.parts.map(part => {
    if (part.type !== "text") {
      return part;
    }

    const text = shownProse(part.text, fenceRenderers);

    return text === part.text ? part : { ...part, text };
  });

  return parts.every((part, index) => part === message.parts[index]) ? message : { ...message, parts };
}
