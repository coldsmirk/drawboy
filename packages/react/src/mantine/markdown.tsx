// Assistant prose as rendered markdown: react-markdown + GFM, fenced code through the fence
// registry (the renderers a host opts into — diagrams, previews — nothing for a fence it hides,
// anything else through CodeBlock), math where the host opts into it — its renderer loaded on the
// first formula — and wide tables panned inside a ScrollArea. Chinese, Japanese and Korean are read
// as they are written, with no space beside a mark or after an address. Model output is untrusted,
// so the rendering carries a URL policy: links open in a new tab without the opener or the referrer,
// and an image loads only where the host allows it (a remote image in model prose is a zero-click
// exfiltration channel); the rest render as links the user may choose to open.
//
// Streaming is handled in two layers (streamdown's architecture, on react-markdown): the text
// is self-healed with remend while live (no naked `**` mid-bold, no half-typed links or fences), then
// split into top-level blocks so only the growing tail block re-enters the remark pipeline
// per token tick — settled blocks are memoized subtrees.

import type { ComponentProps, ReactNode } from "react";
import type { Components, ExtraProps } from "react-markdown";
import type { RemendHandler, RemendOptions } from "remend";

import type { FenceProps, FenceRenderer, MarkdownMath, PluggableList } from "../context";
import type { HastNode } from "../hast";

import { Anchor, ScrollArea, Typography } from "@mantine/core";
import { cjk } from "@streamdown/cjk";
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
import remend, { isWithinCodeBlock } from "remend";

import { RenderBoundary } from "../boundary";
import { useAssistantLocale, useAssistantUi } from "../context";
import { FENCE_LINE } from "../fence-line";
import { IconPhotoOff } from "../icons";
import { splitMarkdownBlocks } from "../markdown-blocks";
import { DISPLAY_MATH } from "../math-display";
import { ViewStateScope } from "../view-state";
import { CodeBlock } from "./code-block";

/**
 * Marks fences inside a still-streaming message — module-level so the component overrides map
 * stays a stable constant while each fence still learns whether its message has settled.
 */
const MarkdownLiveContext = createContext(false);
MarkdownLiveContext.displayName = "MarkdownLiveContext";

/**
 * The fence the kit renders itself; a host's `fenceRenderers` entry replaces it (`null` turns it
 * off).
 */
const DEFAULT_FENCES: Record<string, FenceRenderer> = {
  // Display math before its renderer has loaded (once it has, a formula never reaches a fence).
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

  if (render === "hidden") {
    return null;
  }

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

const NO_PLUGINS: PluggableList = [];

// The rendering plugins of the host's math, once loaded: they load on the first formula, so prose
// without math never pays for them; without the host's math, nothing renders a formula.
function useMath(math: MarkdownMath | undefined, needed: boolean): PluggableList {
  const [rendering, setRendering] = useState<PluggableList | null>(() => math?.loaded() ?? null);

  useEffect(() => {
    if (math === undefined || !needed || rendering !== null) {
      return;
    }

    let current = true;

    math.load().then(
      loaded => {
        if (current) {
          setRendering(loaded);
        }
      },
      () => {
        // The formulas stay as their source.
      }
    );

    return () => {
      current = false;
    };
  }, [math, needed, rendering]);

  return math === undefined || rendering === null ? NO_PLUGINS : rendering;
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

/**
 * Nothing of a fence is drawn before its opening line is whole. A line within a fence stays, the one that
 * closes it among them.
 */
const OPENING_FENCE: RemendHandler = {
  name: "opening-fence",
  // Before the built-ins, which would complete what it takes out.
  priority: -1,
  handle: text => {
    const line = text.lastIndexOf("\n") + 1;
    const fence = FENCE_LINE.exec(text.slice(line))?.groups?.fence;

    return fence === undefined || (line > 0 && isWithinCodeBlock(text, line - 1)) ? text : text.slice(0, -fence.length);
  }
};

const REMEND_OPTIONS: RemendOptions = {
  linkMode: "text-only",
  cjkAutolinkBoundary: true,
  handlers: [OPENING_FENCE, TRAILING_OPEN_MARKER]
};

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
  const mathRendering = useMath(markdown.math, markdown.math !== undefined && MATH.test(deferredText));

  // Self-heal the streaming tail: complete unterminated bold/italic/strikethrough/inline
  // code, hide half-typed links and fences. Settled text is complete — remend would be a no-op tax.
  const repaired = useMemo(
    () => live ? remend(deferredText, REMEND_OPTIONS) : deferredText,
    [deferredText, live]
  );
  const blocks = useMemo(() => splitMarkdownBlocks(repaired), [repaired]);

  // Referentially stable pipeline props — MarkdownBlock's memo depends on it.
  const remark = useMemo(
    () => [
      ...cjk.remarkPluginsBefore,
      remarkGfm,
      ...cjk.remarkPluginsAfter,
      ...markdown.math?.remarkPlugins ?? NO_PLUGINS,
      ...markdown.remarkPlugins ?? NO_PLUGINS,
      ...remarkPlugins
    ] satisfies PluggableList,
    [markdown.math, markdown.remarkPlugins, remarkPlugins]
  );
  const rehype = useMemo(
    () => [
      ...mathRendering,
      ...markdown.rehypePlugins ?? NO_PLUGINS,
      ...rehypePlugins,
      // Last, so links other plugins produce leave the panel too.
      rehypeLinksOutside
    ] satisfies PluggableList,
    [mathRendering, markdown.rehypePlugins, rehypePlugins]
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
