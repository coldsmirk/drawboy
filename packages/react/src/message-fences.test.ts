import type { UiMessage } from "@coldsmirk/drawboy-core";

import { describe, expect, it } from "vitest";

import { messageFences } from "./message-fences";

function reply(...texts: string[]): UiMessage {
  return {
    role: "assistant",
    parts: texts.flatMap(text => [{ type: "step_start" }, { type: "text", text }])
  };
}

describe("messageFences", () => {
  it("are those of every round, in order, wherever they stand and with a language or none", () => {
    expect(messageFences(reply(
      "```SQL\nselect 1\n```\n\n- One:\n\n  ```\n  plain\n  ```\n\n> ~~~chart title=\"Beds\"\n> {}\n> ~~~",
      "Another round.\n\n```sql\nselect 2\n```"
    ))).toEqual([
      {
        language: "sql",
        code: "select 1",
        closed: true
      },
      {
        language: null,
        code: "plain",
        closed: true
      },
      {
        language: "chart",
        code: "{}",
        closed: true
      },
      {
        language: "sql",
        code: "select 2",
        closed: true
      }
    ]);
  });

  it.each([
    { what: "code that is only indented", text: "Like so:\n\n    ```sql\n    select 1\n    ```" },
    { what: "code within a line", text: "Run ```select 1``` first." },
    { what: "prose", text: "No code at all." }
  ])("are none in $what", ({ text }) => {
    expect(messageFences(reply(text))).toEqual([]);
  });

  it("hold what a longer fence shows of a shorter one as the longer one's code", () => {
    expect(messageFences(reply("````markdown\n```sql\nselect 1\n```\n````"))).toMatchObject([{ language: "markdown", code: "```sql\nselect 1\n```" }]);
  });

  it("are the model's, never the user's", () => {
    expect(messageFences({ role: "user", parts: [{ type: "text", text: "```sql\nselect 1\n```" }] })).toEqual([]);
  });

  it.each([
    { written: "with nothing in it", text: "```sql\n```" },
    { written: "with a blank line in it", text: "```sql\n\n```" },
    { written: "with Windows's line ends", text: "```sql\r\nselect 1\r\n```\r\n" },
    { written: "by more marks than opened it", text: "```sql\nselect 1\n`````  " },
    { written: "in a quote", text: "> ```sql\n> select 1\n> ```" },
    { written: "in a list, with prose after it", text: "- ```sql\n  select 1\n  ```\n\nDone." }
  ])("are closed by their closing line, $written", ({ text }) => {
    expect(messageFences(reply(text))).toMatchObject([{ closed: true }]);
  });

  it.each([
    { cut: "in its opening line", text: "```sql" },
    { cut: "after its opening line", text: "```sql\n" },
    { cut: "in its code", text: "```sql\nselect" },
    { cut: "after a line of its code", text: "```sql\nselect 1\n" },
    { cut: "after a line that ends on marks", text: "```sql\nselect ```" },
    { cut: "after fewer marks than opened it", text: "````sql\nselect 1\n```" },
    { cut: "after marks indented as code is", text: "```sql\nselect 1\n    ```" },
    { cut: "by the end of its quote", text: "> ```sql\n> select 1\n>\n\nDone." }
  ])("are not closed where the reply was cut short $cut", ({ text }) => {
    expect(messageFences(reply(text))).toMatchObject([{ language: "sql", closed: false }]);
  });
});
