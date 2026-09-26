// Mermaid diagrams in assistant prose (```mermaid fences). The library (~1MB) loads lazily on
// the first diagram that scrolls into view — a long conversation opened from history renders
// only what the reader reaches; rendering is debounced because a streaming fence is incomplete
// most of the time — failures keep the source visible and retry as the content stabilizes, and
// a fence that settles unrenderable shows its source, never a stale earlier diagram. Theme
// colors resolve from the panel's own tokens (`--drawboy-*` with Mantine fallbacks) at the
// component's DOM node, so container-scoped host retheming reaches the diagrams too.

import type mermaidDefault from "mermaid";

import { CodeHighlightControl } from "@mantine/code-highlight";
import { ActionIcon, Text, Tooltip, useComputedColorScheme } from "@mantine/core";
import { useEffect, useId, useRef, useState } from "react";

import { CodeBlock } from "./code-block";
import { useAssistantLocale } from "./context";
import { IconCode, IconEye } from "./icons";
import { MermaidPreview } from "./mermaid-preview";

// Module-level promise cache: one download, however many diagrams.
let mermaidModule: Promise<{ default: typeof mermaidDefault }> | null = null;

function loadMermaid() {
  mermaidModule ??= import("mermaid").catch((error: unknown) => {
    // A failed download may succeed later: do not cache the failure.
    mermaidModule = null;
    throw error;
  });

  return mermaidModule;
}

/**
 * How far ahead of the viewport a diagram starts rendering.
 */
const VIEWPORT_MARGIN = "240px";

/**
 * The first non-empty custom property from `names`, resolved to a concrete value — mermaid's
 * color parser (khroma) cannot take `var()` reference strings.
 */
function token(style: CSSStyleDeclaration, names: string[]): string {
  for (const name of names) {
    const value = style.getPropertyValue(name).trim();

    if (value !== "") {
      return value;
    }
  }

  return "";
}

/**
 * The panel's tokens as mermaid `themeVariables` (only honored by `theme: "base"`): accent-
 * tinted nodes with the accent border, UI text and dimmed lines, the panel's font stack.
 */
function themeVariables(node: HTMLElement, scheme: "light" | "dark") {
  const style = getComputedStyle(node);
  const surface = token(style, ["--drawboy-surface", "--mantine-color-body"]);
  const text = token(style, ["--mantine-color-text"]);

  return {
    background: surface,
    primaryColor: token(
      style,
      scheme === "dark" ? ["--mantine-primary-color-9"] : ["--mantine-primary-color-0"]
    ),
    primaryTextColor: text,
    primaryBorderColor: token(style, ["--drawboy-accent", "--mantine-primary-color-filled"]),
    secondaryColor: token(style, ["--drawboy-surface-hover", "--mantine-color-default-hover"]),
    tertiaryColor: surface,
    lineColor: token(style, ["--drawboy-muted", "--mantine-color-dimmed"]),
    textColor: text,
    edgeLabelBackground: surface,
    fontFamily: style.fontFamily,
    fontSize: "13px"
  };
}

/**
 * How long the source must hold still before a render attempt — a streaming fence changes every
 * few tokens, and each attempt is a full parse.
 */
const RENDER_DEBOUNCE_MS = 250;

export function MermaidBlock({ source, live = false }: { source: string; live?: boolean }) {
  const locale = useAssistantLocale();
  const scheme = useComputedColorScheme("light");
  const [svg, setSvg] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const [enlarged, setEnlarged] = useState(false);
  const [showSource, setShowSource] = useState(false);
  const [visible, setVisible] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  // Monotonic render sequence: only the newest attempt may publish (renders are async, and an
  // older, slower attempt must not overwrite a newer result).
  const sequence = useRef(0);
  // useId's separator characters are invalid in the CSS selectors mermaid builds internally.
  const elementId = `drawboy-mmd-${useId().replaceAll(/[^\w-]/g, "")}`;

  // Nothing loads or renders until the diagram nears the viewport.
  useEffect(() => {
    const node = rootRef.current;

    if (visible || !node) {
      return;
    }

    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) {
        setVisible(true);
      }
    }, { rootMargin: VIEWPORT_MARGIN });

    observer.observe(node);

    return () => observer.disconnect();
  }, [visible]);

  useEffect(() => {
    if (!visible) {
      return;
    }

    const attempt = ++sequence.current;
    const timer = setTimeout(() => {
      void (async () => {
        try {
          const { default: mermaid } = await loadMermaid();
          const node = rootRef.current;

          if (attempt !== sequence.current || !node) {
            return;
          }

          mermaid.initialize({
            startOnLoad: false,
            // Model output is semi-trusted: strict sanitizes tags and disables click handlers.
            securityLevel: "strict",
            // base is the only built-in theme that honors themeVariables.
            theme: "base",
            themeVariables: themeVariables(node, scheme)
          });
          const rendered = await mermaid.render(elementId, source);

          if (attempt === sequence.current) {
            setSvg(rendered.svg);
            setFailed(false);
          }
        } catch {
          // A failed parse (usually a still-streaming fence) leaves error nodes on <body>.
          document.querySelector(`#${elementId}`)?.remove();
          document.querySelector(`#d${elementId}`)?.remove();

          if (attempt === sequence.current) {
            setFailed(true);

            // Mid-stream, the last good diagram stands in for a half-written source; a
            // settled source that fails shows itself.
            if (!live) {
              setSvg(null);
            }
          }
        }
      })();
    }, RENDER_DEBOUNCE_MS);

    return () => clearTimeout(timer);
  }, [visible, source, scheme, elementId, live]);

  if (svg === null) {
    return (
      <div ref={rootRef} className="drawboy-mermaid">
        <CodeBlock labeled code={source} language="mermaid" live={live} />

        <Text c="dimmed" mt={6} size="xs">
          {failed ? locale.mermaidFailed : locale.mermaidRendering}
        </Text>
      </div>
    );
  }

  if (showSource) {
    return (
      <div ref={rootRef} className="drawboy-mermaid">
        <CodeBlock
          labeled
          code={source}
          language="mermaid"
          controls={[
            <CodeHighlightControl
              key="diagram"
              aria-label={locale.mermaidViewDiagram}
              tooltipLabel={locale.mermaidViewDiagram}
              onClick={() => setShowSource(false)}
            >
              <IconEye size={16} />
            </CodeHighlightControl>
          ]}
        />
      </div>
    );
  }

  return (
    <div ref={rootRef} className="drawboy-mermaid">
      <div
        aria-label={locale.mermaidEnlarge}
        className="drawboy-mermaid-diagram"
        // eslint-disable-next-line react-dom/no-dangerously-set-innerhtml, @typescript-eslint/naming-convention -- mermaid emits locally generated, sanitized SVG (securityLevel: strict); __html is React's fixed key.
        dangerouslySetInnerHTML={{ __html: svg }}
        role="button"
        tabIndex={0}
        onClick={() => setEnlarged(true)}
        onKeyDown={event => {
          if (!(event.key === "Enter" || event.key === " ")) {
            return;
          }

          event.preventDefault();
          setEnlarged(true);
        }}
      />

      <Tooltip label={locale.mermaidViewSource}>
        <ActionIcon
          aria-label={locale.mermaidViewSource}
          className="drawboy-mermaid-source-toggle"
          size="sm"
          variant="default"
          onClick={() => setShowSource(true)}
        >
          <IconCode size={14} />
        </ActionIcon>
      </Tooltip>

      <MermaidPreview opened={enlarged} svg={svg} onClose={() => setEnlarged(false)} />
    </div>
  );
}
