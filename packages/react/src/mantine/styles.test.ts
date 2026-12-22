// What the kit's stylesheet makes of Mantine's, computed: whichever of them a host loads first.

import { readFileSync } from "node:fs";

import { afterEach, describe, expect, it } from "vitest";

const MANTINE = ["@mantine/core/styles.css", "@mantine/code-highlight/styles.css"].map(name => readFileSync(new URL(import.meta.resolve(name)), "utf-8"));
const KIT = readFileSync(new URL(import.meta.resolve("./styles.css")), "utf-8");

afterEach(() => {
  document.head.replaceChildren();
  document.body.replaceChildren();
});

// A rendered `CodeHighlight` in prose, by Mantine's class names.
function codeInProse(): { pre: Element; code: Element } {
  document.body.innerHTML = `<div class="m_d08caa0"><div class="m_e597c321 drawboy-code" data-language="rust"><pre class="m_2c47c4fd"><code class="m_5caae6d3">fn main() {}</code></pre></div></div>`;

  return { pre: document.querySelector("pre")!, code: document.querySelector("code")! };
}

describe("a code block in prose", () => {
  it.each([
    { order: "core first", sheets: MANTINE },
    { order: "core last", sheets: MANTINE.toReversed() }
  ])("is one box, Mantine's stylesheets loaded $order", ({ sheets }) => {
    document.head.append(...[...sheets, KIT].map(text => Object.assign(document.createElement("style"), { textContent: text })));

    const { pre, code } = codeInProse();
    const box = getComputedStyle(pre);

    expect([box.paddingLeft, box.paddingTop, box.marginTop]).toEqual(["0px", "0px", "0px"]);
    expect(box.borderTopLeftRadius).toMatch(/^0/);
    expect(getComputedStyle(code).paddingLeft).toBe("12px");
  });
});
