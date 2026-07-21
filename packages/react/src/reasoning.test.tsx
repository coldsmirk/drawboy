import { screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { Reasoning } from "./reasoning";
import { fakeClient, renderWithAssistant } from "./testing";

describe("Reasoning", () => {
  it("shimmers over a capped window while live, then settles to the quiet label", () => {
    const client = fakeClient();
    const { container, rerender } = renderWithAssistant(
      <Reasoning live text="先分析约束条件。" />,
      client
    );

    // Live: the shimmering "thinking" label and the height-capped tail window.
    expect(screen.getByText("Thinking…")).toBeInTheDocument();
    expect(screen.getByText("先分析约束条件。")).toBeInTheDocument();

    const window = container.querySelector<HTMLElement>(".drawboy-reasoning-window");

    expect(window).not.toBeNull();
    expect(window?.style.maxHeight).not.toBe("");

    rerender(<Reasoning live={false} text="先分析约束条件。" />);

    // Settled: the static label returns and the height cap comes off — re-expanding shows the
    // full text in the document flow.
    expect(screen.getByText("Reasoning")).toBeInTheDocument();
    expect(screen.queryByText("Thinking…")).not.toBeInTheDocument();
    expect(container.querySelector<HTMLElement>(".drawboy-reasoning-window")?.style.maxHeight).toBe("");
  });
});
