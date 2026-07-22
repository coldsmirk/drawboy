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

describe("math", () => {
  it("renders $…$ through KaTeX", () => {
    const { container } = renderWithAssistant(
      <Markdown text="能量守恒：$E = mc^2$。" />,
      fakeClient()
    );

    expect(container.querySelector(".katex")).not.toBeNull();
    expect(container.textContent).toContain("能量守恒");
  });
});
