import { describe, expect, it } from "vitest";

import { splitMarkdownBlocks } from "./markdown-blocks";

describe("splitMarkdownBlocks", () => {
  it("splits top-level blocks and loses no content", () => {
    const text = "# 标题\n\n第一段。\n\n- 甲\n- 乙\n\n```ts\nconst x = 1;\n```\n";
    const blocks = splitMarkdownBlocks(text);

    expect(blocks.length).toBeGreaterThan(2);
    expect(blocks.join("")).toBe(text);
  });

  it("keeps a multi-paragraph list as one block", () => {
    const blocks = splitMarkdownBlocks("- 第一项\n\n  续段\n- 第二项");

    expect(blocks).toHaveLength(1);
  });

  it("reunites display math that a blank line split", () => {
    const text = "前文。\n\n$$\na = 1\n\nb = 2\n$$\n\n后文。";
    const blocks = splitMarkdownBlocks(text);
    const math = blocks.find(block => block.includes("a = 1"));

    expect(math).toContain("b = 2");
    expect(countIn(math ?? "", "$$")).toBe(2);
    expect(blocks.join("")).toBe(text);
  });

  it("does not chain-merge after a code fence containing lone $$", () => {
    const text = "```sh\necho $$\n```\n\n普通段落。";
    const blocks = splitMarkdownBlocks(text);

    expect(blocks).toHaveLength(2);
  });

  it("keeps documents with link reference definitions whole", () => {
    const text = "See [the docs][1].\n\nMore prose.\n\n[1]: https://example.com/docs";

    expect(splitMarkdownBlocks(text)).toEqual([text]);
  });

  it("keeps documents with footnotes whole", () => {
    const text = "正文引用[^1]。\n\n[^1]: 脚注内容。";

    expect(splitMarkdownBlocks(text)).toEqual([text]);
  });

  it("returns nothing for empty input", () => {
    expect(splitMarkdownBlocks("")).toEqual([]);
  });
});

function countIn(text: string, needle: string): number {
  return text.split(needle).length - 1;
}
