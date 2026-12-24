import type { Components } from "react-markdown";

import type { FenceRenderers } from "../context";

import { screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { math } from "../math";
import { Markdown } from "./markdown";
import { fakeClient, renderWithAssistant } from "./testing";

// The host opts into math, as a host of this kit does.
const WITH_MATH = { markdown: { math } };

// The words drawn, the line ends between blocks left out.
function wordsIn(container: HTMLElement): string {
  return container.querySelector(".drawboy-markdown")?.textContent.replaceAll("\n", "") ?? "";
}

// The words drawn of `text` at every moment of its being written, and of the whole once it is.
function moments(text: string, fenceRenderers: FenceRenderers = {}): string[] {
  const { container, rerender } = renderWithAssistant(<Markdown live text="" />, fakeClient(), { fenceRenderers });

  const seen = Array.from({ length: text.length }, (_, index) => {
    rerender(<Markdown live text={text.slice(0, index + 1)} />);

    return wordsIn(container);
  });

  rerender(<Markdown text={text} />);

  return [...seen, wordsIn(container)];
}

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

  it("renders display math split by a blank line as one formula", async () => {
    const { container } = renderWithAssistant(
      <Markdown text={"$$\na = 1\n\nb = 2\n$$"} />,
      fakeClient(),
      WITH_MATH
    );

    // KaTeX loads with the first formula.
    expect(await screen.findByText((_content, element) => element?.classList.contains("katex-display") ?? false)).toBeInTheDocument();
    expect(container.querySelectorAll(".katex-display")).toHaveLength(1);
    expect(container.textContent).not.toContain("$$");
    // A wide formula pans inside a ScrollArea.
    expect(container.querySelector(":scope .drawboy-math-display .katex-display")).not.toBeNull();
  });

  it("reads single dollars as currency, not math", () => {
    const { container } = renderWithAssistant(
      <Markdown text="The fee is between $5 and $10." />,
      fakeClient(),
      WITH_MATH
    );

    expect(container.textContent).toContain("between $5 and $10");
    expect(container.querySelector(".katex")).toBeNull();
  });

  it("renders inline $$ math through KaTeX", async () => {
    const { container } = renderWithAssistant(
      <Markdown text="能量守恒：$$E = mc^2$$。" />,
      fakeClient(),
      WITH_MATH
    );

    expect(await screen.findByText((_content, element) => element?.classList.contains("katex") ?? false)).toBeInTheDocument();
    expect(container.textContent).toContain("能量守恒");
  });

  it("keeps a formula as its source where the host offers no math", () => {
    const { container } = renderWithAssistant(
      <Markdown text={"能量守恒：$$E = mc^2$$。\n\n```math\na = 1\n```"} />,
      fakeClient()
    );

    expect(container.textContent).toContain("$$E = mc^2$$");
    expect(container.querySelector(".katex")).toBeNull();
    expect(container.querySelector(".drawboy-math-source")).not.toBeNull();
  });

  it("keeps diagrams and previews as code where the host opts into neither", () => {
    const { container } = renderWithAssistant(
      <Markdown text={"```mermaid\ngraph TD; A-->B;\n```\n\n```html\n<p>hello</p>\n```"} />,
      fakeClient()
    );

    expect(screen.queryByText("Rendering diagram…")).toBeNull();
    expect(screen.queryByRole("button", { name: "Preview (sandboxed)" })).toBeNull();
    expect(container.textContent).toContain("graph TD; A-->B;");
    expect(container.textContent).toContain("<p>hello</p>");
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

  it("resolves reference-style links across blocks", () => {
    renderWithAssistant(
      <Markdown text={"See [the docs][1].\n\nMore prose.\n\n[1]: https://example.com/docs"} />,
      fakeClient()
    );

    expect(screen.getByRole("link", { name: "the docs" })).toHaveAttribute("href", "https://example.com/docs");
  });
});

describe("prose in Chinese, Japanese and Korean", () => {
  it.each([
    { text: "**状态：**已批准", drawn: "<strong>状态：</strong>已批准" },
    { text: "**请假申请（年假）**已提交", drawn: "<strong>请假申请（年假）</strong>已提交" },
    { text: "这是**“重要”**的事", drawn: "这是<strong>“重要”</strong>的事" },
    { text: "**この文は太字です。**次の文です", drawn: "<strong>この文は太字です。</strong>次の文です" },
    { text: "**한국어 구문(괄호 포함)**을 강조", drawn: "<strong>한국어 구문(괄호 포함)</strong>을 강조" },
    { text: "~~作废。~~改为", drawn: "<del>作废。</del>改为" }
  ])("reads the marks of $text as their writer meant them", ({ text, drawn }) => {
    const { container } = renderWithAssistant(<Markdown text={text} />, fakeClient());

    expect(container.querySelector("p")?.innerHTML).toBe(drawn);
  });

  it("ends an address where the sentence goes on", () => {
    renderWithAssistant(<Markdown text="详见 https://example.com/a，然后继续。" />, fakeClient());

    expect(screen.getByRole("link", { name: "https://example.com/a" })).toHaveAttribute("href", "https://example.com/a");
    expect(screen.getByText(/，然后继续。$/)).toBeInTheDocument();
  });
});

describe("a fence as it is written", () => {
  const QUESTIONS = "Three are waiting.\n\n```next_questions\nApprove the first.\nWhy **three**?\n```\n\nThat is all.";
  const CODE = "Like so:\n\n```sql\nselect 1\n```\n\nThat is all.";

  it("shows nothing at any moment of one the host hides", () => {
    const seen = moments(QUESTIONS, { next_questions: "hidden" });

    expect(seen.filter(drawn => !"Three are waiting.That is all.".startsWith(drawn))).toEqual([]);
    expect(seen.at(-1)).toBe("Three are waiting.That is all.");
  });

  it("shows any other from the end of its opening line, once its language is known", () => {
    const seen = moments(CODE);
    const first = seen.findIndex(drawn => !"Like so:".startsWith(drawn));

    expect(CODE.slice(0, first + 1)).toBe("Like so:\n\n```sql\n");
    expect(seen.at(-1)).toContain("select 1");
  });

  it.each(["- One:\n  ```sq", "> Quoted\n> ```", "~~~", "1. ```sql"])("waits for the end of the opening line in %j", text => {
    const { container } = renderWithAssistant(<Markdown live text={text} />, fakeClient());

    expect(container.querySelector("pre, code")).toBeNull();
    expect(wordsIn(container)).not.toMatch(/[`~]|sq/);
  });
});

describe("the URL policy", () => {
  it("opens links outside the panel without the opener or the referrer", () => {
    renderWithAssistant(
      <Markdown text={"[external](https://example.com) and a note[^1].\n\n[^1]: The note."} />,
      fakeClient()
    );

    const external = screen.getByRole("link", { name: "external" });

    expect(external).toHaveAttribute("target", "_blank");
    expect(external).toHaveAttribute("rel", "noopener noreferrer nofollow");

    // An in-document anchor stays in place.
    const footnote = screen.getByRole("link", { name: "1" });

    expect(footnote).not.toHaveAttribute("target");
  });

  it("drops script URLs", () => {
    renderWithAssistant(<Markdown text="[click](javascript:alert(1))" />, fakeClient());

    expect(screen.getByText("click").getAttribute("href") ?? "").not.toContain("javascript");
  });

  it("keeps remote images from loading unless the host allows them", () => {
    const text = "![chart](https://evil.example/leak?d=secret)";
    const blocked = renderWithAssistant(<Markdown text={text} />, fakeClient());

    expect(blocked.container.querySelector("img")).toBeNull();

    const link = screen.getByRole("link", { name: /chart/ });

    expect(link).toHaveAttribute("href", "https://evil.example/leak?d=secret");
    expect(link).toHaveAttribute("rel", "noopener noreferrer nofollow");
    blocked.unmount();

    const allowed = renderWithAssistant(<Markdown text={text} />, fakeClient(), {
      markdown: { allowImage: url => url.startsWith("https://evil.example/") }
    });
    const image = allowed.container.querySelector("img");

    expect(image).toHaveAttribute("src", "https://evil.example/leak?d=secret");
    expect(image).toHaveAttribute("referrerpolicy", "no-referrer");
  });
});
