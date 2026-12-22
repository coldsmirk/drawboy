// Mermaid diagrams in assistant prose (```mermaid fences). The library (~1MB) loads lazily with
// the first diagram, and the virtualized transcript mounts only the messages near the viewport —
// a long conversation opened from history renders only what the reader reaches. A diagram
// renders as soon as it mounts, while its message is still out of view, so the transcript
// absorbs the change of size instead of shifting it under the reader. A streaming fence is
// incomplete most of the time, so its renders are debounced — failures keep the source visible
// and retry as the content stabilizes, and a fence that settles unrenderable shows its source,
// never a stale earlier diagram. Theme colors resolve from the panel's own tokens (`--drawboy-*`
// with Mantine fallbacks) at the component's DOM node, so container-scoped host retheming
// reaches the diagrams too. The render is view state: a diagram scrolled away and back shows at
// once instead of rendering again, and a source that failed to render is not parsed again (a
// library that failed to download is tried again — the next download may succeed).
//
// Model output is untrusted, and mermaid fetches while it renders (an image shape's picture, an
// actor's icon, an `<img>` in a label, a `url()` in a style) — sanitizing the finished SVG would
// be too late. So a source that could make the browser fetch anything (see mermaid-policy) does
// not render by itself: it shows its source, says why, and renders once the reader asks — a
// choice kept as view state, like the render. Every render also runs under mermaid's `secure`
// list extended to the keys that carry CSS or label markup, so a diagram's directives and front
// matter cannot bring a stylesheet, theme variables, fonts, a label-HTML switch, or a sanitizer
// configuration of their own. The host's Content-Security-Policy (`img-src`) stays
// the guarantee the browser itself gives.

import type mermaidDefault from "mermaid";

import { CodeHighlightControl } from "@mantine/code-highlight";
import { ActionIcon, Text, Tooltip, useComputedColorScheme } from "@mantine/core";
import { useEffect, useId, useMemo, useRef, useState } from "react";

import { useAssistantLocale } from "../context";
import { IconCode, IconEye } from "../icons";
import { useViewState } from "../view-state";
import { CodeBlock } from "./code-block";
import { loadsExternalContent, SECURE_KEYS } from "./mermaid-policy";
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
 * How long a streaming source must hold still before a render attempt — a live fence changes
 * every few tokens, and each attempt is a full parse. A settled source renders at once.
 */
const RENDER_DEBOUNCE_MS = 250;

/**
 * The last render attempt: the source and scheme it was made from, whether that source failed to
 * render, and the diagram to show — mid-stream, an earlier source's stands in for a half-written
 * one.
 */
interface Render {
  source: string;
  scheme: "light" | "dark";
  failed: boolean;
  svg: string | null;
}

export function MermaidBlock({ source, live = false }: { source: string; live?: boolean }) {
  const locale = useAssistantLocale();
  const scheme = useComputedColorScheme("light");
  const [render, setRender] = useViewState<Render | null>("mermaid-render", null);
  // The library did not download: said for this mount only, since the next download may succeed.
  const [unavailable, setUnavailable] = useState(false);
  const [enlarged, setEnlarged] = useState(false);
  const [showSource, setShowSource] = useViewState("mermaid-source", false);
  const [consented, setConsented] = useViewState("mermaid-consent", false);
  const external = useMemo(() => loadsExternalContent(source), [source]);
  // A source that could fetch as it renders waits for the reader's request.
  const held = external && !consented;
  const rootRef = useRef<HTMLDivElement>(null);
  // Monotonic render sequence: only the newest attempt may publish (renders are async, and an
  // older, slower attempt must not overwrite a newer result).
  const sequence = useRef(0);
  // useId's separator characters are invalid in the CSS selectors mermaid builds internally.
  const elementId = `drawboy-mmd-${useId().replaceAll(/[^\w-]/g, "")}`;
  // Attempted from exactly this source in this scheme: nothing left to do — a source renders, or
  // fails to, the same way every time.
  const current = render?.source === source && render.scheme === scheme;

  useEffect(() => {
    if (current || held) {
      return;
    }

    const attempt = ++sequence.current;
    const timer = setTimeout(() => {
      void (async () => {
        const loaded = await loadMermaid().catch(() => null);

        if (attempt !== sequence.current) {
          return;
        }

        if (loaded === null) {
          setUnavailable(true);

          return;
        }

        const mermaid = loaded.default;
        const node = rootRef.current;

        if (!node) {
          return;
        }

        try {
          mermaid.initialize({
            startOnLoad: false,
            // Model output is semi-trusted: strict sanitizes tags and disables click handlers.
            securityLevel: "strict",
            secure: SECURE_KEYS,
            // base is the only built-in theme that honors themeVariables.
            theme: "base",
            // Its default look, neo, draws a shadow, and a border that fades, whatever the theme says.
            look: "classic",
            themeVariables: themeVariables(node, scheme)
          });
          const rendered = await mermaid.render(elementId, source);

          if (attempt === sequence.current) {
            setRender({
              source,
              scheme,
              failed: false,
              svg: rendered.svg
            });
            setUnavailable(false);
          }
        } catch {
          // A failed parse (usually a still-streaming fence) leaves error nodes on <body>.
          document.querySelector(`#${elementId}`)?.remove();
          document.querySelector(`#d${elementId}`)?.remove();

          if (attempt === sequence.current) {
            setRender(previous => {
              return {
                source,
                scheme,
                failed: true,
                svg: previous?.svg ?? null
              };
            });
          }
        }
      })();
    }, live ? RENDER_DEBOUNCE_MS : 0);

    return () => clearTimeout(timer);
  }, [current, held, source, scheme, elementId, live, setRender]);

  if (held) {
    return (
      <div ref={rootRef} className="drawboy-mermaid">
        <CodeBlock
          labeled
          code={source}
          language="mermaid"
          live={live}
          // The reader agrees to a finished source: mid-stream, more of it is still to come.
          controls={live
            ? undefined
            : [
                <CodeHighlightControl
                  key="render"
                  aria-label={locale.mermaidRender}
                  tooltipLabel={locale.mermaidRender}
                  onClick={() => setConsented(true)}
                >
                  <IconEye size={16} />
                </CodeHighlightControl>
              ]}
        />

        <Text c="dimmed" mt={6} size="xs">
          {locale.mermaidExternal}
        </Text>
      </div>
    );
  }

  // Mid-stream, the last good diagram stands in for a half-written source; a settled source that
  // fails shows itself, never an earlier diagram.
  const svg = render === null || (render.failed && !live) ? null : render.svg;
  const failed = unavailable || render?.failed === true;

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
