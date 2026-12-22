import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { ViewStateRoot } from "../view-state";
import { Markdown } from "./markdown";
import { mermaid } from "./mermaid";
import { fakeClient, renderWithAssistant } from "./testing";

// The host opts into the mermaid renderer, as a host of this kit does.
const WITH_DIAGRAMS = { fenceRenderers: { mermaid } };

vi.mock("mermaid", () => {
  return {
    default: {
      initialize: vi.fn(),
      render: vi.fn().mockResolvedValue({ svg: "<svg viewBox=\"0 0 10 10\"></svg>" })
    }
  };
});

describe("mermaid fences", () => {
  it("routes ```mermaid to the diagram block, source visible while unrendered", () => {
    renderWithAssistant(
      <Markdown text={"```mermaid\ngraph TD; A-->B;\n```"} />,
      fakeClient(),
      WITH_DIAGRAMS
    );

    expect(screen.getByText(/graph TD/)).toBeInTheDocument();
    expect(screen.getByText("Rendering diagram…")).toBeInTheDocument();
  });

  it("keeps other fences on the plain code block", () => {
    renderWithAssistant(
      <Markdown text={"```js\nconsole.log(1)\n```"} />,
      fakeClient(),
      WITH_DIAGRAMS
    );

    expect(screen.getByText(/console\.log/)).toBeInTheDocument();
    expect(screen.queryByText("Rendering diagram…")).not.toBeInTheDocument();
  });
});

describe("streaming code collapse", () => {
  it("keeps a streaming fence expanded, then folds it when the message settles", () => {
    const long = `\`\`\`js\n${Array.from({ length: 20 }, (_, at) => `console.log(${at});`).join("\n")}\n\`\`\``;
    const { rerender } = renderWithAssistant(<Markdown live text={long} />, fakeClient(), WITH_DIAGRAMS);

    // Live: expanded — the overlay expand button stays hidden.
    expect(screen.getByText("Show full code")).toHaveAttribute("data-hidden", "true");

    rerender(<Markdown live={false} text={long} />);
    expect(screen.getByText("Show full code")).not.toHaveAttribute("data-hidden");
  });
});

describe("settled failures", () => {
  it("shows a settled source that cannot render instead of an earlier diagram", async () => {
    const mermaid = await import("mermaid");
    const render = vi.mocked(mermaid.default.render);
    const { rerender } = renderWithAssistant(
      <Markdown live text={"```mermaid\ngraph TD; A-->B;\n```"} />,
      fakeClient(),
      WITH_DIAGRAMS
    );

    // Mid-stream, the diagram renders.
    await screen.findByLabelText("View source", undefined, { timeout: 2000 });

    // The final source fails: its source shows, with the failure said.
    render.mockRejectedValueOnce(new Error("parse error"));
    rerender(<Markdown live={false} text={"```mermaid\ngraph TD; A-->\n```"} />);

    expect(await screen.findByText(/could not be rendered/, undefined, { timeout: 2000 })).toBeInTheDocument();
    expect(screen.queryByLabelText("View source")).not.toBeInTheDocument();
  });
});

describe("diagram/source toggle", () => {
  it("switches the rendered diagram to the source view and back", async () => {
    renderWithAssistant(
      <Markdown text={"```mermaid\ngraph TD; A-->B;\n```"} />,
      fakeClient(),
      WITH_DIAGRAMS
    );

    // A settled source renders at once; the mocked mermaid resolves with an svg.
    const toggle = await screen.findByLabelText("View source", undefined, { timeout: 2000 });

    fireEvent.click(toggle);
    expect(screen.getByText(/graph TD/)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("View diagram"));
    expect(await screen.findByLabelText("View source")).toBeInTheDocument();
  });
});

describe("the configuration lockdown", () => {
  it("renders an ordinary diagram by itself, with mermaid's secure keys extended", async () => {
    const mermaid = await import("mermaid");

    renderWithAssistant(<Markdown text={"```mermaid\ngraph TD; A-->B;\n```"} />, fakeClient(), WITH_DIAGRAMS);

    await screen.findByLabelText("View source", undefined, { timeout: 2000 });

    const [config] = vi.mocked(mermaid.default.initialize).mock.calls.at(-1) ?? [];

    // The look its default theme draws has shadows, and borders that fade.
    expect(config).toMatchObject({
      securityLevel: "strict",
      theme: "base",
      look: "classic"
    });
    expect(config?.secure).toEqual(expect.arrayContaining([
      // mermaid's own
      "secure",
      "securityLevel",
      "startOnLoad",
      "maxTextSize",
      "suppressErrorRendering",
      "maxEdges",
      // what carries CSS or label markup
      "themeCSS",
      "themeVariables",
      "fontFamily",
      "altFontFamily",
      "dompurifyConfig",
      "htmlLabels"
    ]));
  });
});

describe("diagrams that load external content", () => {
  const external = "```mermaid\nflowchart LR\n  A@{ img: \"http://127.0.0.1:5382/beacon?review=mermaid-policy\", label: \"Audit\" }\n```";

  it("renders one only once the reader asks", async () => {
    const mermaid = await import("mermaid");
    const render = vi.mocked(mermaid.default.render);

    renderWithAssistant(<Markdown text={external} />, fakeClient(), WITH_DIAGRAMS);

    expect(screen.getByText(/beacon/)).toBeInTheDocument();
    expect(screen.getByText("This diagram loads external content, so it renders only on request.")).toBeInTheDocument();

    // A settled source that may render does so at once: this one is still waiting.
    await act(async () => {
      await new Promise(resolve => {
        setTimeout(resolve, 50);
      });
    });

    expect(render).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Render diagram" }));

    expect(await screen.findByLabelText("View source", undefined, { timeout: 2000 })).toBeInTheDocument();
    expect(render).toHaveBeenCalledOnce();
    expect(render.mock.calls[0]?.[1]).toContain("img:");
  });

  it("offers the render only once the source is finished", () => {
    const { rerender } = renderWithAssistant(<Markdown live text={external} />, fakeClient(), WITH_DIAGRAMS);

    expect(screen.getByText("This diagram loads external content, so it renders only on request.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Render diagram" })).not.toBeInTheDocument();

    rerender(<Markdown live={false} text={external} />);

    expect(screen.getByRole("button", { name: "Render diagram" })).toBeInTheDocument();
  });

  it("keeps the reader's request with the diagram scrolled away and back", async () => {
    const mermaid = await import("mermaid");
    const render = vi.mocked(mermaid.default.render);
    const fence = <Markdown text={external} />;
    const { rerender } = renderWithAssistant(<ViewStateRoot>{fence}</ViewStateRoot>, fakeClient(), WITH_DIAGRAMS);

    fireEvent.click(screen.getByRole("button", { name: "Render diagram" }));
    await screen.findByLabelText("View source", undefined, { timeout: 2000 });

    rerender(<ViewStateRoot>{null}</ViewStateRoot>);
    rerender(<ViewStateRoot>{fence}</ViewStateRoot>);

    expect(screen.getByLabelText("View source")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Render diagram" })).not.toBeInTheDocument();
    expect(render).toHaveBeenCalledOnce();
  });
});

describe("kept renders", () => {
  it("shows a diagram remounted in the transcript at once, without rendering it again", async () => {
    const mermaid = await import("mermaid");
    const render = vi.mocked(mermaid.default.render);
    const fence = <Markdown text={"```mermaid\ngraph LR; K-->R;\n```"} />;
    const { rerender } = renderWithAssistant(<ViewStateRoot>{fence}</ViewStateRoot>, fakeClient(), WITH_DIAGRAMS);

    await screen.findByLabelText("View source", undefined, { timeout: 2000 });

    const renders = render.mock.calls.length;

    // Scrolled out of the transcript and back: the message unmounts, its view state stays.
    rerender(<ViewStateRoot>{null}</ViewStateRoot>);
    rerender(<ViewStateRoot>{fence}</ViewStateRoot>);

    expect(screen.getByLabelText("View source")).toBeInTheDocument();
    expect(screen.queryByText("Rendering diagram…")).not.toBeInTheDocument();
    expect(render.mock.calls).toHaveLength(renders);
  });

  it("keeps a source that does not render, without parsing it again", async () => {
    const mermaid = await import("mermaid");
    const render = vi.mocked(mermaid.default.render);
    const fence = <Markdown text={"```mermaid\ngraph TD; A-->\n```"} />;

    render.mockRejectedValueOnce(new Error("parse error"));

    const { rerender } = renderWithAssistant(<ViewStateRoot>{fence}</ViewStateRoot>, fakeClient(), WITH_DIAGRAMS);

    expect(await screen.findByText(/could not be rendered/, undefined, { timeout: 2000 })).toBeInTheDocument();

    const renders = render.mock.calls.length;

    rerender(<ViewStateRoot>{null}</ViewStateRoot>);
    rerender(<ViewStateRoot>{fence}</ViewStateRoot>);

    expect(screen.getByText(/could not be rendered/)).toBeInTheDocument();

    // Any attempt would have run by now (a settled source renders at once).
    await act(async () => {
      await new Promise(resolve => {
        setTimeout(resolve, 50);
      });
    });

    expect(render.mock.calls).toHaveLength(renders);
    expect(screen.getByText(/could not be rendered/)).toBeInTheDocument();
  });
});
