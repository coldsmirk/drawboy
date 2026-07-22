import type { Components } from "react-markdown";

import { screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { Markdown } from "./markdown";
import { fakeClient, renderWithAssistant } from "./testing";

describe("streaming markdown", () => {
  it("renders block-split prose completely", () => {
    const { container } = renderWithAssistant(
      <Markdown text={"# 标题\n\n第一段。\n\n第二段带 **加粗**。"} />,
      fakeClient()
    );

    expect(screen.getByRole("heading", { name: "标题" })).toBeInTheDocument();
    expect(screen.getByText("第一段。")).toBeInTheDocument();
    expect(container.querySelector("strong")).toHaveTextContent("加粗");
  });

  it("renders display math split by a blank line as one formula", () => {
    const { container } = renderWithAssistant(
      <Markdown text={"$$\na = 1\n\nb = 2\n$$"} />,
      fakeClient()
    );

    expect(container.querySelector(".katex-display")).not.toBeNull();
    expect(container.textContent).not.toContain("$$");
  });

  it("hides a bare trailing opener but keeps closers and code content", () => {
    // A dangling opener whose content has not arrived: hidden.
    const opener = renderWithAssistant(<Markdown live text="强调即将出现**" />, fakeClient());

    expect(opener.container.textContent).not.toContain("**");

    // A completed pair whose closer sits at the very end: intact.
    const closer = renderWithAssistant(<Markdown live text="这里是**加粗**" />, fakeClient());

    expect(closer.container.querySelector("strong")).toHaveTextContent("加粗");

    // Inside a streaming code fence, ** is code content — untouched.
    const fence = renderWithAssistant(<Markdown live text={"```py\nx = 2**"} />, fakeClient());

    expect(fence.container.querySelector("code")).toHaveTextContent("x = 2**");
  });

  it("self-heals unterminated inline syntax only while live", () => {
    const { container, rerender } = renderWithAssistant(
      <Markdown live text="这里有**加粗片段" />,
      fakeClient()
    );

    // Live: remend completes the bold, so no naked asterisks flash by.
    expect(container.querySelector("strong")).toHaveTextContent("加粗片段");
    expect(container.textContent).not.toContain("**");

    // Settled malformed text renders verbatim — no silent rewriting of final content.
    rerender(<Markdown live={false} text="这里有**加粗片段" />);
    expect(container.textContent).toContain("**加粗片段");
  });

  it("never re-renders settled blocks while the tail streams", () => {
    let headingRenders = 0;
    const probe: Components = {
      h1: ({ children }) => {
        headingRenders += 1;

        return <h1>{children}</h1>;
      }
    };

    const { rerender } = renderWithAssistant(
      <Markdown live components={probe} text={"# 稳定标题\n\n正在生成的段落"} />,
      fakeClient()
    );
    const settled = headingRenders;

    rerender(<Markdown live components={probe} text={"# 稳定标题\n\n正在生成的段落，又流出了更多文字"} />);
    rerender(<Markdown live components={probe} text={"# 稳定标题\n\n正在生成的段落，又流出了更多文字。\n\n新的一段。"} />);

    expect(screen.getByText("新的一段。")).toBeInTheDocument();
    expect(headingRenders).toBe(settled);
  });
});
