// An ```html fence in assistant prose: its source, and — on request — a sandboxed preview. The
// preview runs only when the user asks (nothing model-written executes by itself), in an iframe
// with an opaque origin (sandboxed without allow-same-origin: no cookies, no storage, no reach
// into the host page) under a Content-Security-Policy that refuses every fetch — scripts,
// styles, images, and fonts come only from the snippet itself. What no policy can stop is the
// frame navigating itself; a preview that does is closed at once, so another page never
// renders inside the panel.

import { CodeHighlightControl } from "@mantine/code-highlight";
import { ActionIcon, Text, Tooltip } from "@mantine/core";
import { useRef, useState } from "react";

import { CodeBlock } from "./code-block";
import { useAssistantLocale } from "./context";
import { IconCode, IconPlayerPlay } from "./icons";
import { useViewState } from "./view-state";

/**
 * Inline script and style run; nothing is fetched — images, fonts, and media only from data:
 * and blob: URLs.
 */
const PREVIEW_POLICY = [
  "default-src 'none'",
  "script-src 'unsafe-inline'",
  "style-src 'unsafe-inline'",
  "img-src data: blob:",
  "font-src data:",
  "media-src data: blob:"
].join("; ");

function previewDocument(code: string): string {
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${PREVIEW_POLICY}"><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>${code}</body></html>`;
}

export function HtmlBlock({ code, live = false }: { code: string; live?: boolean }) {
  const locale = useAssistantLocale();
  const [previewing, setPreviewing] = useViewState("html-preview", false);
  const [navigated, setNavigated] = useState(false);
  // The frame's loads: the snippet's own is the first; any later one is a navigation away.
  const loads = useRef(0);

  // A streaming fence is half-written: its source only.
  if (live || !previewing) {
    return (
      <>
        <CodeBlock
          labeled
          code={code}
          language="html"
          live={live}
          controls={live
            ? undefined
            : [
                <CodeHighlightControl
                  key="preview"
                  aria-label={locale.htmlPreview}
                  tooltipLabel={locale.htmlPreview}
                  onClick={() => {
                    loads.current = 0;
                    setNavigated(false);
                    setPreviewing(true);
                  }}
                >
                  <IconPlayerPlay size={16} />
                </CodeHighlightControl>
              ]}
        />

        {navigated
          ? (
              <Text c="dimmed" mt={6} role="status" size="xs">
                {locale.htmlNavigated}
              </Text>
            )
          : null}
      </>
    );
  }

  return (
    <div className="drawboy-html-preview">
      <iframe
        className="drawboy-html-frame"
        referrerPolicy="no-referrer"
        sandbox="allow-scripts"
        srcDoc={previewDocument(code)}
        title={locale.htmlPreviewTitle}
        onLoad={() => {
          loads.current += 1;

          if (loads.current > 1) {
            setNavigated(true);
            setPreviewing(false);
          }
        }}
      />

      <Tooltip label={locale.htmlViewSource}>
        <ActionIcon
          aria-label={locale.htmlViewSource}
          className="drawboy-html-source-toggle"
          size="sm"
          variant="default"
          onClick={() => setPreviewing(false)}
        >
          <IconCode size={14} />
        </ActionIcon>
      </Tooltip>
    </div>
  );
}
