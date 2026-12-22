// An ```html fence in assistant prose: its source, and — on request — a sandboxed preview. The
// preview runs only when the user asks (nothing model-written executes by itself), in an iframe
// with an opaque origin (sandboxed without allow-same-origin: no cookies, no storage, no reach
// into the host page) under a Content-Security-Policy that refuses every fetch — scripts,
// styles, images, and fonts come only from the snippet itself. That policy cannot stop the frame
// navigating itself (the host's `frame-src` can), so the panel shows a document only once it has
// proven to be the preview's own: each preview mints a nonce, and the document's first script —
// gone before the snippet runs, so neither the snippet nor a page it navigates to can read the
// nonce — posts it back once its document has loaded. The frame stays hidden until a load is
// matched by that proof (either may arrive first). A load left unproven (a navigation that cut
// the preview's own load short) closes the preview unseen; any load after a proven one closes it
// too, but a page the frame opens after its own load shows until then — no event tells the panel
// sooner.

import { CodeHighlightControl } from "@mantine/code-highlight";
import { ActionIcon, Text, Tooltip } from "@mantine/core";
import { nanoid } from "nanoid";
import { useLayoutEffect, useRef, useState } from "react";

import { useAssistantLocale } from "../context";
import { IconCode, IconPlayerPlay } from "../icons";
import { useViewState } from "../view-state";
import { CodeBlock } from "./code-block";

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

/**
 * The proof a preview document posts once it has loaded, with its preview's nonce.
 */
const PREVIEW_LOADED = "drawboy:html-preview-loaded";

/**
 * How long a load waits for its proof before it counts as another page's.
 */
const PROOF_WAIT_MS = 1000;

/**
 * The document's first script. It keeps the nonce in a closure and removes itself before the
 * snippet runs, then posts the proof on its own document's load: a trusted event (a snippet can
 * dispatch a `load` of its own), heard at the window's bubble phase (an element's load never
 * reaches it), to the panel window captured up front (a snippet can replace `parent`).
 */
function bootstrap(nonce: string): string {
  const proof = JSON.stringify({ type: PREVIEW_LOADED, nonce });

  return `(()=>{const panel=parent;document.currentScript.remove();addEventListener("load",event=>{if(event.isTrusted)panel.postMessage(${proof},"*")})})()`;
}

function previewDocument(code: string, nonce: string): string {
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${PREVIEW_POLICY}"><script>${bootstrap(nonce)}</script><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>${code}</body></html>`;
}

function isProof(data: unknown, nonce: string): boolean {
  return typeof data === "object"
    && data !== null
    && (data as { type?: unknown }).type === PREVIEW_LOADED
    && (data as { nonce?: unknown }).nonce === nonce;
}

/**
 * Where a preview stands: nothing yet, a load waiting for its proof, a proof waiting for its
 * load, or shown.
 */
type Standing = "idle" | "loaded" | "proven" | "shown";

function HtmlPreview({
  code,
  onNavigated,
  onViewSource
}: {
  code: string;
  onNavigated: () => void;
  onViewSource: () => void;
}) {
  const locale = useAssistantLocale();
  const [nonce] = useState(nanoid);
  const [shown, setShown] = useState(false);
  const frameRef = useRef<HTMLIFrameElement>(null);
  const standing = useRef<Standing>("idle");
  const wait = useRef<ReturnType<typeof setTimeout>>(undefined);

  // From the frame's insertion on: its document may post before a passive effect would run.
  useLayoutEffect(() => {
    const onMessage = (event: MessageEvent) => {
      if (event.source !== frameRef.current?.contentWindow || !isProof(event.data, nonce)) {
        return;
      }

      if (standing.current === "idle") {
        standing.current = "proven";
      } else if (standing.current === "loaded") {
        clearTimeout(wait.current);
        standing.current = "shown";
        setShown(true);
      }
    };

    window.addEventListener("message", onMessage);

    return () => {
      window.removeEventListener("message", onMessage);
      clearTimeout(wait.current);
    };
  }, [nonce]);

  return (
    <div className="drawboy-html-preview">
      <iframe
        ref={frameRef}
        className="drawboy-html-frame"
        referrerPolicy="no-referrer"
        sandbox="allow-scripts"
        srcDoc={previewDocument(code, nonce)}
        // Out of sight and out of the accessibility tree until its document is proven the
        // preview's own — inline, so the guarantee never depends on the stylesheet.
        style={shown ? undefined : { visibility: "hidden" }}
        title={locale.htmlPreviewTitle}
        onLoad={() => {
          if (standing.current === "proven") {
            standing.current = "shown";
            setShown(true);
          } else if (standing.current === "idle") {
            standing.current = "loaded";
            wait.current = setTimeout(onNavigated, PROOF_WAIT_MS);
          } else {
            // A second load without a proof, or any load after one: the frame navigated.
            onNavigated();
          }
        }}
      />

      <Tooltip label={locale.htmlViewSource}>
        <ActionIcon
          aria-label={locale.htmlViewSource}
          className="drawboy-html-source-toggle"
          size="sm"
          variant="default"
          onClick={onViewSource}
        >
          <IconCode size={14} />
        </ActionIcon>
      </Tooltip>
    </div>
  );
}

export function HtmlBlock({ code, live = false }: { code: string; live?: boolean }) {
  const locale = useAssistantLocale();
  const [previewing, setPreviewing] = useViewState("html-preview", false);
  const [navigated, setNavigated] = useState(false);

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
    <HtmlPreview
      code={code}
      onNavigated={() => {
        setNavigated(true);
        setPreviewing(false);
      }}
      onViewSource={() => setPreviewing(false)}
    />
  );
}
