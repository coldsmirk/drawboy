// Assistant prose as rendered markdown: react-markdown + GFM built in, fences through the
// pluggable CodeBlock, ```mermaid fences as themed diagrams (the library lazy-loads on first
// encounter), $…$ / $$…$$ math through KaTeX, wide tables panned inside a ScrollArea. Hosts
// can still extend the pipeline through `remarkPlugins` / `rehypePlugins` / `components`.
//
// Streaming is handled in two layers (streamdown's architecture, on react-markdown): the text
// is self-healed with remend while live (no naked `**` mid-bold, no half-typed links), then
// split into top-level blocks so only the growing tail block re-enters the remark pipeline
// per token tick — settled blocks are memoized subtrees.

import type { ReactNode } from "react";
import type { Components, Options } from "react-markdown";
import type { RemendHandler, RemendOptions } from "remend";

import { ScrollArea, Typography } from "@mantine/core";
import { createContext, isValidElement, memo, use, useDeferredValue, useMemo } from "react";
import ReactMarkdown from "react-markdown";
import rehypeKatex from "rehype-katex";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import remend, { isWithinCodeBlock } from "remend";

import { CodeBlock } from "./code-block";
import { splitMarkdownBlocks } from "./markdown-blocks";
import { MermaidBlock } from "./mermaid-block";

import "katex/dist/katex.min.css";

/**
 * react-markdown's own plugin-list type, re-derived so this package adds no unified dep.
 */
type PluggableList = NonNullable<Options["remarkPlugins"]>;

/**
 * Marks fences inside a still-streaming message — module-level so the component overrides map
 * stays a stable constant while each fence still learns whether its message has settled.
 */
const MarkdownLiveContext = createContext(false);
MarkdownLiveContext.displayName = "MarkdownLiveContext";

function FencedCode({ children }: { children?: ReactNode }) {
  const live = use(MarkdownLiveContext);
  const child = isValidElement(children)
    ? (children as { props: { className?: string; children?: unknown } })
    : null;
  const language = /language-(?<lang>\S+)/.exec(child?.props.className ?? "")?.groups?.lang?.toLowerCase();
  const code = String(child?.props.children ?? "").replace(/\n$/, "");

  if (language === "mermaid") {
    return <MermaidBlock live={live} source={code} />;
  }

  return <CodeBlock labeled code={code} language={language} live={live} />;
}

function MarkdownTable({ children }: { children?: ReactNode }) {
  return (
    <ScrollArea>
      <table>{children}</table>
    </ScrollArea>
  );
}

export interface MarkdownProps {
  text: string;
  /**
   * Marks the streaming tail: renders the growing-edge caret.
   */
  live?: boolean;
  remarkPlugins?: PluggableList;
  rehypePlugins?: PluggableList;
  /**
   * Extra component overrides merged over the defaults (e.g. a mermaid fence handler).
   */
  components?: Components;
}

const NO_PLUGINS: PluggableList = [];

/**
 * remend completes `**bold` once content follows, but a bare trailing `**`/`~~` whose content
 * has not arrived yet stays — and renders as literal marks for a tick. Strip it only when it
 * is UNPAIRED (an odd count means it opens, not closes) and outside code fences, whose
 * content must stay verbatim.
 */
const TRAILING_OPEN_MARKER: RemendHandler = {
  name: "trailing-open-marker",
  // After the built-ins: a pair remend completed no longer ends with a marker.
  priority: 200,
  handle: text => {
    const marker = /(?:\*\*|~~)$/.exec(text)?.[0];

    if (!marker || isWithinCodeBlock(text, text.length - marker.length)) {
      return text;
    }

    const occurrences = text.match(marker === "**" ? /\*\*/g : /~~/g)?.length ?? 0;

    return occurrences % 2 === 1 ? text.slice(0, -marker.length) : text;
  }
};

const REMEND_OPTIONS: RemendOptions = { linkMode: "text-only", handlers: [TRAILING_OPEN_MARKER] };

/**
 * One top-level block through its own react-markdown instance. Memoized with the default
 * shallow comparison — the parent keeps every prop referentially stable, so during streaming
 * only the block whose text actually changed re-parses.
 */
const MarkdownBlock = memo(({
  text,
  remarkPlugins,
  rehypePlugins,
  components
}: {
  text: string;
  remarkPlugins: PluggableList;
  rehypePlugins: PluggableList;
  components: Components;
}) => (
  <ReactMarkdown components={components} rehypePlugins={rehypePlugins} remarkPlugins={remarkPlugins}>
    {text}
  </ReactMarkdown>
));

MarkdownBlock.displayName = "MarkdownBlock";

/**
 * Memoized at every level: settled messages skip entirely, settled blocks inside the live
 * message skip via MarkdownBlock, and the tail block re-parses on a deferred value, keeping
 * input responsive under fast token streams.
 */
export const Markdown = memo(({
  text,
  live = false,
  remarkPlugins = NO_PLUGINS,
  rehypePlugins = NO_PLUGINS,
  components
}: MarkdownProps) => {
  const deferredText = useDeferredValue(text);

  // Self-heal the streaming tail: complete unterminated bold/italic/strikethrough/inline
  // code, hide half-typed links. Settled text is complete — remend would be a no-op tax.
  const repaired = useMemo(
    () => live ? remend(deferredText, REMEND_OPTIONS) : deferredText,
    [deferredText, live]
  );
  const blocks = useMemo(() => splitMarkdownBlocks(repaired), [repaired]);

  // Referentially stable pipeline props — MarkdownBlock's memo depends on it.
  const remark = useMemo(() => [remarkGfm, remarkMath, ...remarkPlugins], [remarkPlugins]);
  const rehype = useMemo(() => [rehypeKatex, ...rehypePlugins], [rehypePlugins]);
  const merged = useMemo(() => {
    return {
      pre: FencedCode,
      table: MarkdownTable,
      ...components
    };
  }, [components]);

  return (
    <Typography className="drawboy-markdown" data-live={live || undefined}>
      <MarkdownLiveContext value={live}>
        {blocks.map((block, index) => (
          <MarkdownBlock
            key={index}
            components={merged}
            rehypePlugins={rehype}
            remarkPlugins={remark}
            text={block}
          />
        ))}
      </MarkdownLiveContext>
    </Typography>
  );
});

Markdown.displayName = "Markdown";
