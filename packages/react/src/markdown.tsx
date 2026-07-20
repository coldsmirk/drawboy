// Assistant prose as rendered markdown: react-markdown + GFM built in, fences through the
// pluggable CodeBlock, wide tables panned inside a ScrollArea. KaTeX / mermaid are the host's
// optional lazy plugins — pass them through `remarkPlugins` / `rehypePlugins` / `components`
// instead of this package hard-depending on them.

import type { ReactNode } from "react";
import type { Components, Options } from "react-markdown";

import { ScrollArea, Typography } from "@mantine/core";
import { isValidElement, memo, useDeferredValue } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";

import { CodeBlock } from "./code-block";

/**
 * react-markdown's own plugin-list type, re-derived so this package adds no unified dep.
 */
type PluggableList = NonNullable<Options["remarkPlugins"]>;

function FencedCode({ children }: { children?: ReactNode }) {
  const child = isValidElement(children)
    ? (children as { props: { className?: string; children?: unknown } })
    : null;
  const language = /language-(?<lang>\S+)/.exec(child?.props.className ?? "")?.groups?.lang;
  const code = String(child?.props.children ?? "").replace(/\n$/, "");

  return <CodeBlock code={code} language={language?.toLowerCase()} />;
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

/**
 * Memoized: during streaming only the trailing part's text changes, so settled messages never
 * re-parse per token — and the tail itself re-parses on a deferred value, keeping input
 * responsive under fast token streams.
 */
const NO_PLUGINS: PluggableList = [];

export const Markdown = memo(({
  text,
  live = false,
  remarkPlugins = NO_PLUGINS,
  rehypePlugins = NO_PLUGINS,
  components
}: MarkdownProps) => {
  const deferredText = useDeferredValue(text);

  return (
    <Typography className="drawboy-markdown" data-live={live || undefined}>
      <ReactMarkdown
        rehypePlugins={rehypePlugins}
        remarkPlugins={[remarkGfm, ...remarkPlugins]}
        components={{
          pre: FencedCode,
          table: MarkdownTable,
          ...components
        }}
      >
        {deferredText}
      </ReactMarkdown>
    </Typography>
  );
});

Markdown.displayName = "Markdown";
