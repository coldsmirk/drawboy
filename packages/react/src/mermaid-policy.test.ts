import mermaid from "mermaid";
import { describe, expect, it } from "vitest";

import { loadsExternalContent, SECURE_KEYS } from "./mermaid-policy";

/**
 * What a diagram's own configuration reaches in the real mermaid, with its `secure` list as it
 * ships or as the renderer extends it.
 */
async function configured(source: string, secure?: string[]) {
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    ...secure && { secure },
    theme: "base",
    themeVariables: { primaryColor: "#123456" }
  });
  await mermaid.parse(source);

  const config = mermaid.mermaidAPI.getConfig();

  return {
    ...config,
    primaryColor: (config.themeVariables as { primaryColor?: string } | undefined)?.primaryColor
  };
}

describe("the configuration lockdown", () => {
  it.each([
    [
      "a directive",
      "%%{init: {\"themeCSS\": \".node { background: url(https://example.com/a) }\", \"fontFamily\": \"x; background: url(https://example.com/b)\", \"themeVariables\": {\"primaryColor\": \"red\"}, \"htmlLabels\": false, \"flowchart\": {\"htmlLabels\": false, \"curve\": \"step\"}}}%%\nflowchart LR\n  A --> B"
    ],
    [
      "front matter",
      "---\nconfig:\n  themeCSS: \".node { background: url(https://example.com/a) }\"\n  fontFamily: \"x; background: url(https://example.com/b)\"\n  themeVariables:\n    primaryColor: red\n  htmlLabels: false\n  flowchart:\n    htmlLabels: false\n    curve: step\n---\nflowchart LR\n  A --> B"
    ]
  ])("keeps %s from bringing CSS or label markup of its own", async (_label, source) => {
    const shipped = await configured(source);

    // As mermaid ships, the diagram's stylesheet, fonts, theme, and label switch all apply.
    expect(shipped.themeCSS).toContain("url(");
    expect(shipped.fontFamily).toContain("url(");
    expect(shipped.primaryColor).toBe("red");
    expect(shipped.htmlLabels).toBe(false);

    const locked = await configured(source, SECURE_KEYS);

    expect(locked.themeCSS).toBeUndefined();
    expect(locked.fontFamily).not.toContain("url(");
    expect(locked.primaryColor).toBe("#123456");
    expect(locked.htmlLabels).toBeUndefined();
    expect(locked.flowchart?.htmlLabels).not.toBe(false);
    // What carries neither still applies.
    expect(locked.flowchart?.curve).toBe("step");
  });
});

describe("sources that could fetch as they render", () => {
  it.each([
    ["an image shape (the review's payload)", "flowchart LR\n  A@{ img: \"http://127.0.0.1:5382/beacon?review=mermaid-policy\", label: \"Audit\" }"],
    ["an image shape over several lines", "flowchart LR\n  A@{\n    \"img\" : \"https://example.com/p.png\"\n  }"],
    ["an <img src> label", "flowchart LR\n  A[\"<img src='https://example.com/p.png' width='40'/> Logo\"] --> B"],
    ["a formatting tag with attributes", "flowchart LR\n  A[\"<span style='color:red'>hi</span>\"] --> B"],
    ["an SVG image tag", "flowchart LR\n  A[\"<svg><image href='https://example.com/p.png'/></svg>\"] --> B"],
    ["a style statement with url(", "flowchart LR\n  A --> B\n  style A fill:#f9f,background-image:url(https://example.com/p.png)"],
    ["a classDef with url(", "flowchart LR\n  A:::leak --> B\n  classDef leak background:url('https://example.com/p.png')"],
    ["a linkStyle with url(", "flowchart LR\n  A --> B\n  linkStyle 0 stroke:URL(https://example.com/p.svg#p)"],
    ["image-set(", "flowchart LR\n  A --> B\n  style A background-image:image-set(\"https://example.com/p.png\" 1x)"],
    ["-webkit-image-set(", "flowchart LR\n  A --> B\n  style A background-image:-webkit-image-set(\"https://example.com/p.png\" 1x)"],
    ["a CSS function spaced from its parenthesis", "flowchart LR\n  A --> B\n  style A background:url (https://example.com/p.png)"],
    ["a directive's themeCSS with @import", "%%{init: {\"themeCSS\": \"@import 'https://example.com/x.css';\"}}%%\nflowchart LR\n  A --> B"],
    ["a directive's @font-face", "%%{init: {\"themeCSS\": \"@font-face { font-family: x; src: local(x) }\"}}%%\nflowchart LR\n  A --> B"],
    ["front matter config with url(", "---\nconfig:\n  themeCSS: \".node rect { fill: url(https://example.com/p.svg#p) }\"\n---\nflowchart LR\n  A --> B"],
    ["a sequence actor's icon", "sequenceDiagram\n  participant A\n  properties A: {\"class\": \"x\", \"icon\": \"https://example.com/i.png\"}\n  A->>A: hi"],
    ["a sequence actor's properties read from the page", "sequenceDiagram\n  participant A\n  details A: actor-details\n  A->>A: hi"]
  ])("counts %s", (_label, source) => {
    expect(loadsExternalContent(source)).toBe(true);
  });

  it.each([
    ["mermaid entity codes in a stylesheet", "flowchart LR\n  A:::c --> B\n  classDef c --a:url#40;https://example.com/p.png#41;,background-image:var(--a);"],
    ["HTML character references", "flowchart LR\n  A --> B\n  style A background:u&#114;l&lpar;https://example.com/p.png)"],
    ["a CSS escape", "flowchart LR\n  A --> B\n  style A background:\\75 rl(https://example.com/p.png)"],
    ["an escaped at-rule", "%%{init: {\"themeCSS\": \"@\\\\69mport 'https://example.com/x.css';\"}}%%\nflowchart LR\n  A --> B"],
    ["a CSS comment inside the function name", "flowchart LR\n  A --> B\n  style A background:u/**/rl(https://example.com/p.png)"],
    ["a hex-escaped tag in a label", "flowchart LR\n  A@{ label: \"\\x3cimg src=https://example.com/p.png\\x3e\" }"],
    ["a Unicode-escaped tag in a label", "flowchart LR\n  A@{ label: \"\\u003cimg src=https://example.com/p.png\\u003e\" }"],
    ["an escaped image key", "flowchart LR\n  A@{ \"i\\x6dg\": \"https://example.com/p.png\" }"],
    ["an image key split by an escaped line break", "flowchart LR\n  A@{\n    \"i\\\n    mg\": \"https://example.com/p.png\"\n  }"],
    ["an escaped letter inside a tag name", "flowchart LR\n  A[\"<i\\mg src=https://example.com/p.png>\"] --> B"]
  ])("sees through %s", (_label, source) => {
    expect(loadsExternalContent(source)).toBe(true);
  });
});

describe("sources that render by themselves", () => {
  it.each([
    ["a flowchart with edge labels", "flowchart TD\n  A[Start] -->|text| B{Decide}\n  B -->|yes| C[Done]\n  B -- no --> D((Stop))"],
    ["<br> and <b> labels", "flowchart LR\n  A[\"first line<br>second\"] --> B[\"<b>bold</b> and <i>italic</i><br/>more<br />end\"]"],
    ["a one-line graph", "graph TD; A-->B;"],
    ["a sequence diagram", "sequenceDiagram\n  participant A as Alice\n  A->>+B: Hello<br/>there\n  Note right of B: thinks\n  B-->>-A: Hi\n  loop Every minute\n    A-)B: ping\n  end\n  rect rgb(191, 223, 255)\n    A->>B: in a box\n  end"],
    ["a class diagram with generics and annotations", "classDiagram\n  class Shape{\n    <<interface>>\n    +List~int~ points\n    +draw() void\n  }\n  Shape <|-- Circle\n  Circle *-- Point\n  Shape <.. Canvas"],
    ["a state diagram with a choice", "stateDiagram-v2\n  state if_state <<choice>>\n  [*] --> if_state\n  if_state --> Negative: n < 0\n  if_state --> Positive: n >= 0"],
    ["an ER diagram", "erDiagram\n  CUSTOMER ||--o{ ORDER : places\n  ORDER ||--|{ LINE-ITEM : contains\n  CUSTOMER {\n    string name\n    string custNumber PK\n  }"],
    ["a gantt chart", "gantt\n  title A Gantt Diagram\n  dateFormat YYYY-MM-DD\n  section Section\n  A task :a1, 2014-01-01, 30d\n  Another task :after a1, 20d"],
    ["a mindmap with an icon", "mindmap\n  root((mindmap))\n    Origins\n      ::icon(fa fa-book)\n      Long history"],
    ["plain links", "flowchart LR\n  A --> B\n  click A href \"https://example.com\" _blank"],
    ["entity codes for text", "flowchart LR\n  A[\"A double quote:#quot;\"] --> B[\"A dec char:#9829;\"]"],
    ["colors in styles", "flowchart LR\n  A --> B\n  style A fill:#f9f,stroke:#333,stroke-width:4px\n  classDef warm fill:rgb(255, 200, 150),color:#000;"]
  ])("lets %s render", (_label, source) => {
    expect(loadsExternalContent(source)).toBe(false);
  });
});
