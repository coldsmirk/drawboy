import { fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { Markdown } from "./markdown";
import { fakeClient, renderWithAssistant } from "./testing";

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
      fakeClient()
    );

    expect(screen.getByText(/graph TD/)).toBeInTheDocument();
    expect(screen.getByText("Rendering diagram…")).toBeInTheDocument();
  });

  it("keeps other fences on the plain code block", () => {
    renderWithAssistant(
      <Markdown text={"```js\nconsole.log(1)\n```"} />,
      fakeClient()
    );

    expect(screen.getByText(/console\.log/)).toBeInTheDocument();
    expect(screen.queryByText("Rendering diagram…")).not.toBeInTheDocument();
  });
});

describe("streaming code collapse", () => {
  it("keeps a streaming fence expanded, then folds it when the message settles", () => {
    const long = `\`\`\`js\n${Array.from({ length: 20 }, (_, at) => `console.log(${at});`).join("\n")}\n\`\`\``;
    const { rerender } = renderWithAssistant(<Markdown live text={long} />, fakeClient());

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
      fakeClient()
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
      fakeClient()
    );

    // The mocked mermaid resolves after the 250ms debounce with a rendered svg.
    const toggle = await screen.findByLabelText("View source", undefined, { timeout: 2000 });

    fireEvent.click(toggle);
    expect(screen.getByText(/graph TD/)).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("View diagram"));
    expect(await screen.findByLabelText("View source")).toBeInTheDocument();
  });
});
