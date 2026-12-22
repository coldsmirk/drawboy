import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { html } from "./html";
import { Markdown } from "./markdown";
import { fakeClient, renderWithAssistant } from "./testing";

// The host opts into the html renderer, as a host of this kit does.
const WITH_PREVIEWS = { fenceRenderers: { html } };

const NAVIGATED = "The preview tried to open another page and was closed.";

/**
 * Opens a snippet's preview. jsdom loads a frame it attaches by itself, a moment later (as
 * about:blank — it runs no srcdoc): that load stands for the preview document's own.
 */
function openPreview() {
  const view = renderWithAssistant(<Markdown text={"```html\n<p>hello</p>\n```"} />, fakeClient(), WITH_PREVIEWS);

  fireEvent.click(screen.getByRole("button", { name: "Preview (sandboxed)" }));

  const frame = view.container.querySelector("iframe");

  if (frame === null) {
    throw new Error("no preview frame");
  }

  const srcdoc = frame.getAttribute("srcdoc") ?? "";
  const nonce = /"nonce":"(?<nonce>[^"]+)"/.exec(srcdoc)?.groups?.nonce ?? "";
  const loaded = new Promise<void>(resolve => {
    frame.addEventListener("load", () => resolve(), { once: true });
  });

  return {
    ...view,
    frame,
    srcdoc,
    nonce,
    loaded
  };
}

/**
 * The proof the preview document posts on its load.
 */
function prove(nonce: string, source: MessageEventSource | null) {
  act(() => {
    dispatchEvent(new MessageEvent("message", { data: { type: "drawboy:html-preview-loaded", nonce }, source }));
  });
}

describe("the HTML preview", () => {
  it("runs only on request, sandboxed under a policy that refuses every fetch", () => {
    const { container } = renderWithAssistant(
      <Markdown text={"```html\n<p>hello</p>\n```"} />,
      fakeClient(),
      WITH_PREVIEWS
    );

    expect(container.querySelector("iframe")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Preview (sandboxed)" }));

    const frame = container.querySelector("iframe");

    expect(frame).toHaveAttribute("sandbox", "allow-scripts");
    expect(frame?.getAttribute("srcdoc")).toContain("default-src 'none'");
    // Nothing shows until the document proves to be the preview's own.
    expect(frame).not.toBeVisible();
  });

  it("shows the preview once its load is proven, the proof arriving first", async () => {
    const {
      frame,
      nonce,
      loaded
    } = openPreview();

    prove(nonce, frame.contentWindow);
    expect(frame).not.toBeVisible();

    await act(async () => {
      await loaded;
    });

    expect(frame).toBeVisible();
  });

  it("shows the preview once its load is proven, the load arriving first", async () => {
    const {
      frame,
      nonce,
      loaded
    } = openPreview();

    await act(async () => {
      await loaded;
    });

    expect(frame).not.toBeVisible();
    prove(nonce, frame.contentWindow);
    expect(frame).toBeVisible();
  });

  it("closes a preview whose load is never proven", async () => {
    const { container, loaded } = openPreview();

    await act(async () => {
      await loaded;
    });

    expect(await screen.findByText(NAVIGATED, undefined, { timeout: 3000 })).toBeInTheDocument();
    expect(container.querySelector("iframe")).toBeNull();
  });

  it("closes a proven preview that loads again", async () => {
    const {
      container,
      frame,
      nonce,
      loaded
    } = openPreview();

    prove(nonce, frame.contentWindow);

    await act(async () => {
      await loaded;
    });

    expect(frame).toBeVisible();
    fireEvent.load(frame);

    expect(container.querySelector("iframe")).toBeNull();
    expect(screen.getByText(NAVIGATED)).toBeInTheDocument();
  });

  it("ignores a proof with another nonce or from another window", async () => {
    const {
      container,
      frame,
      nonce,
      loaded
    } = openPreview();

    prove("another", frame.contentWindow);
    // The panel's own window.
    prove(nonce, document.defaultView);

    await act(async () => {
      await loaded;
    });

    expect(frame).not.toBeVisible();
    expect(await screen.findByText(NAVIGATED, undefined, { timeout: 3000 })).toBeInTheDocument();
    expect(container.querySelector("iframe")).toBeNull();
  });

  it("proves only its own document's load, from a first script gone before the snippet runs", () => {
    const { srcdoc, nonce } = openPreview();
    const script = /<script>(?<script>.*?)<\/script>/.exec(srcdoc)?.groups?.script ?? "";
    const panel = { postMessage: vi.fn() };
    const self = { remove: vi.fn() };
    let onLoad: ((event: { isTrusted: boolean }) => void) | undefined;

    // The policy, then the script, then the snippet.
    expect(srcdoc.indexOf("Content-Security-Policy")).toBeLessThan(srcdoc.indexOf("<script>"));
    expect(srcdoc.indexOf("</script>")).toBeLessThan(srcdoc.indexOf("<p>hello</p>"));

    // eslint-disable-next-line no-new-func -- runs the preview's own first script against stand-ins for the frame's globals (jsdom runs no srcdoc).
    new Function("parent", "document", "addEventListener", script)(
      panel,
      { currentScript: self },
      (type: string, listener: typeof onLoad) => {
        expect(type).toBe("load");
        onLoad = listener;
      }
    );

    expect(self.remove).toHaveBeenCalledOnce();

    // A load the snippet dispatches itself proves nothing.
    onLoad?.({ isTrusted: false });
    expect(panel.postMessage).not.toHaveBeenCalled();

    onLoad?.({ isTrusted: true });
    expect(panel.postMessage).toHaveBeenCalledExactlyOnceWith({ type: "drawboy:html-preview-loaded", nonce }, "*");
  });
});
