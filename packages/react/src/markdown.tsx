// Assistant prose as rendered markdown: react-markdown + GFM, fenced code through the fence
// registry (```mermaid diagrams and ```html previews by default, anything else through
// CodeBlock), math between $$ delimiters through KaTeX — loaded on the first formula — and wide
// tables panned inside a ScrollArea. Model output is untrusted, so the rendering carries a URL
// policy: links open in a new tab without the opener or the referrer, and an image loads only
// where the host allows it (a remote image in model prose is a zero-click exfiltration channel);
// the rest render as links the user may choose to open. Single-dollar math is off: `$5 to $10`
// is currency, not a formula.
//
// Streaming is handled in two layers (streamdown's architecture, on react-markdown): the text
// is self-healed with remend while live (no naked `**` mid-bold, no half-typed links), then
// split into top-level blocks so only the growing tail block re-enters the remark pipeline
// per token tick — settled blocks are memoized subtrees.

import type { ComponentProps, ReactNode } from "react";
import type { Components, ExtraProps } from "react-markdown";
import type { RemendHandler, RemendOptions } from "remend";

import type { FenceProps, FenceRenderer, PluggableList } from "./context";

import { Anchor, ScrollArea, Typography } from "@mantine/core";
import {
  createContext,
  isValidElement,
  memo,
  use,
  useDeferredValue,
  useEffect,
  useMemo,
  useState
} from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import remend, { isWithinCodeBlock } from "remend";

import { RenderBoundary } from "./boundary";
import { CodeBlock } from "./code-block";
import { useAssistantLocale, useAssistantUi } from "./context";
import { HtmlBlock } from "./html-block";
import { IconPhotoOff } from "./icons";
import { splitMarkdownBlocks } from "./markdown-blocks";
import { MermaidBlock } from "./mermaid-block";
import { ViewStateScope } from "./view-state";

type Pluggable = PluggableList[number];

/**
 * Marks fences inside a still-streaming message — module-level so the component overrides map
 * stays a stable constant while each fence still learns whether its message has settled.
 */
const MarkdownLiveContext = createContext(false);
MarkdownLiveContext.displayName = "MarkdownLiveContext";

/**
 * The fences the kit renders itself; a host's `fenceRenderers` entry replaces one (`null`
 * turns it off).
 */
const DEFAULT_FENCES: Record<string, FenceRenderer> = {
  mermaid: fence => <MermaidBlock live={fence.live} source={fence.code} />,
  html: fence => <HtmlBlock code={fence.code} live={fence.live} />,
  // Display math before KaTeX has loaded (once it has, a formula never reaches a fence).
  math: fence => <pre className="drawboy-math-source">{fence.code}</pre>
};

// A registered renderer, called as a component so a throw lands in the boundary around it.
function Fence({ render, ...fence }: FenceProps & { render: FenceRenderer }) {
  return render(fence);
}

function FenceContent({ children }: { children?: ReactNode }) {
  const live = use(MarkdownLiveContext);
  const { fenceRenderers } = useAssistantUi();
  const child = isValidElement(children)
    ? (children as { props: { className?: string; children?: unknown } })
    : null;
  const language = /language-(?<lang>\S+)/.exec(child?.props.className ?? "")?.groups?.lang?.toLowerCase();
  const code = String(child?.props.children ?? "").replace(/\n$/, "");
  const block = <CodeBlock labeled code={code} language={language} live={live} />;

  if (language === undefined) {
    return block;
  }

  const render = Object.hasOwn(fenceRenderers, language) ? fenceRenderers[language] : DEFAULT_FENCES[language];

  if (!render) {
    return block;
  }

  // A renderer that throws falls back to the plain code block.
  return (
    <RenderBoundary fallback={block} resetKey={code}>
      <Fence code={code} language={language} live={live} render={render} />
    </RenderBoundary>
  );
}

function FencedCode({ node, children }: ComponentProps<"pre"> & ExtraProps) {
  const start = node?.position?.start;

  // Where the fence starts in its block addresses what the reader chose in it (a fence a plugin
  // made has no source position: its block is its only address).
  return (
    <ViewStateScope id={start ? `fence@${start.line}:${start.column}` : "fence"}>
      <FenceContent>{children}</FenceContent>
    </ViewStateScope>
  );
}

function MarkdownTable({ children }: { children?: ReactNode }) {
  return (
    <ScrollArea>
      <table>{children}</table>
    </ScrollArea>
  );
}

/**
 * The wrapper the display-math plugin puts around a formula.
 */
const DISPLAY_MATH = "drawboy-math-display";

function MarkdownDiv({
  node: _node,
  className,
  children,
  ...attributes
}: ComponentProps<"div"> & ExtraProps) {
  // A wide formula pans inside a ScrollArea instead of bursting a narrow panel.
  return className === DISPLAY_MATH
    ? (
        <ScrollArea className={DISPLAY_MATH} scrollbars="x">
          {children}
        </ScrollArea>
      )
    : <div className={className} {...attributes}>{children}</div>;
}

function hostOf(url: string): string {
  try {
    return new URL(url, document.baseURI).host;
  } catch {
    return url;
  }
}

function MarkdownImage({
  src,
  alt,
  title
}: ComponentProps<"img">) {
  const locale = useAssistantLocale();
  const { markdown } = useAssistantUi();
  const url = typeof src === "string" ? src : "";

  // An empty source is one the URL transform refused (an unsafe protocol).
  if (url === "") {
    return alt === undefined || alt === "" ? null : <span>{alt}</span>;
  }

  if (markdown.allowImage?.(url) === true) {
    return <img alt={alt ?? ""} loading="lazy" referrerPolicy="no-referrer" src={url} title={title} />;
  }

  return (
    <Anchor
      className="drawboy-image-link"
      href={url}
      rel="noopener noreferrer nofollow"
      size="sm"
      target="_blank"
      title={url}
    >
      <IconPhotoOff size={14} />
      {alt === undefined || alt === "" ? locale.imageBlocked(hostOf(url)) : alt}
    </Anchor>
  );
}

/**
 * The hast shape the link policy walks.
 */
interface HastNode {
  type: string;
  tagName?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
}

function openLinksOutside(node: HastNode): void {
  if (node.type === "element" && node.tagName === "a") {
    const href = node.properties?.href;

    if (typeof href === "string" && !href.startsWith("#")) {
      node.properties = {
        ...node.properties,
        target: "_blank",
        rel: ["noopener", "noreferrer", "nofollow"]
      };
    }
  }

  const children = node.children ?? [];

  for (const child of children) {
    openLinksOutside(child);
  }
}

/**
 * A rehype plugin: links leave the panel — a new tab, without the opener or the referrer.
 * In-document anchors (footnotes) stay where they are.
 */
function rehypeLinksOutside() {
  return openLinksOutside;
}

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
function rehypeScrollDisplayMath() {
  return wrapDisplayMath;
}

// KaTeX (and its renderer) load on the first formula: prose without math never pays for them.
let katexLoad: Promise<Pluggable> | null = null;
let katexPlugin: Pluggable | null = null;

function loadKatex(): Promise<Pluggable> {
  katexLoad ??= import("rehype-katex").then(
    module => {
      katexPlugin = module.default;

      return module.default;
    },
    (error: unknown) => {
      // A failed download may succeed later: do not cache the failure.
      katexLoad = null;
      throw error;
    }
  );

  return katexLoad;
}

function useKatex(needed: boolean): Pluggable | null {
  // Both the initial value and the update wrap the plugin: it is a function, which React would
  // otherwise call as an initializer or an updater.
  const [plugin, setPlugin] = useState<Pluggable | null>(() => katexPlugin);

  useEffect(() => {
    if (!needed || plugin !== null) {
      return;
    }

    let current = true;

    loadKatex().then(
      loaded => {
        if (current) {
          setPlugin(() => loaded);
        }
      },
      () => {
        // The formulas stay as their source.
      }
    );

    return () => {
      current = false;
    };
  }, [needed, plugin]);

  return plugin;
}

/**
 * Math the pipeline renders: `$$…$$` (inline or display) and ```math fences.
 */
const MATH = /\$\$|^ {0,3}(?:`{3,}|~{3,})\s*math\b/m;

export interface MarkdownProps {
  text: string;
  /**
   * Marks the streaming tail: renders the growing-edge caret.
   */
  live?: boolean;
  /**
   * Plugins and component overrides for this instance, over the provider's `markdown` options.
   */
  remarkPlugins?: PluggableList;
  rehypePlugins?: PluggableList;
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
  const { markdown } = useAssistantUi();
  const deferredText = useDeferredValue(text);
  const katex = useKatex(MATH.test(deferredText));

  // Self-heal the streaming tail: complete unterminated bold/italic/strikethrough/inline
  // code, hide half-typed links. Settled text is complete — remend would be a no-op tax.
  const repaired = useMemo(
    () => live ? remend(deferredText, REMEND_OPTIONS) : deferredText,
    [deferredText, live]
  );
  const blocks = useMemo(() => splitMarkdownBlocks(repaired), [repaired]);

  // Referentially stable pipeline props — MarkdownBlock's memo depends on it.
  const remark = useMemo(
    () => [
      remarkGfm,
      [remarkMath, { singleDollarTextMath: false }],
      ...markdown.remarkPlugins ?? NO_PLUGINS,
      ...remarkPlugins
    ] satisfies PluggableList,
    [markdown.remarkPlugins, remarkPlugins]
  );
  const rehype = useMemo(
    () => [
      ...katex === null ? [] : [katex, rehypeScrollDisplayMath],
      ...markdown.rehypePlugins ?? NO_PLUGINS,
      ...rehypePlugins,
      // Last, so links other plugins produce leave the panel too.
      rehypeLinksOutside
    ] satisfies PluggableList,
    [katex, markdown.rehypePlugins, rehypePlugins]
  );
  const merged = useMemo(() => {
    return {
      pre: FencedCode,
      table: MarkdownTable,
      img: MarkdownImage,
      div: MarkdownDiv,
      ...markdown.components,
      ...components
    };
  }, [markdown.components, components]);

  return (
    <Typography className="drawboy-markdown" data-live={live || undefined}>
      <MarkdownLiveContext value={live}>
        {blocks.map((block, index) => (
          <ViewStateScope key={index} id={String(index)}>
            <MarkdownBlock
              components={merged}
              rehypePlugins={rehype}
              remarkPlugins={remark}
              text={block}
            />
          </ViewStateScope>
        ))}
      </MarkdownLiveContext>
    </Typography>
  );
});

Markdown.displayName = "Markdown";
