import type { AssistantPart, UiMessage } from "@coldsmirk/drawboy-core";

import type { FenceRenderers } from "./context";

import { describe, expect, it } from "vitest";

import { messageText } from "./message-text";
import { shownMessage } from "./shown-message";

const HIDDEN: { fenceRenderers: FenceRenderers } = {
  fenceRenderers: {
    mermaid: () => null,
    next_questions: "hidden",
    sql: null
  }
};

function reply(...texts: string[]): Extract<UiMessage, { role: "assistant" }> {
  return {
    role: "assistant",
    parts: texts.map<AssistantPart>(text => {
      return { type: "text", text };
    })
  };
}

function shown(text: string): string {
  return messageText(shownMessage(reply(text), HIDDEN));
}

describe("a reply as its reader is shown it", () => {
  it.each([
    { written: "at the end", text: "Prose.\n\n```next_questions\nWhy?\n```" },
    { written: "by four backticks", text: "Prose.\n\n````next_questions\nWhy?\n````" },
    { written: "by tildes", text: "Prose.\n\n~~~next_questions\nWhy?\n~~~" },
    { written: "indented", text: "Prose.\n\n  ```next_questions\n  Why?\n  ```" },
    { written: "with Windows's line ends", text: "Prose.\r\n\r\n```next_questions\r\nWhy?\r\n```\r\n" },
    { written: "with its name in capitals", text: "Prose.\n\n```NEXT_QUESTIONS\nWhy?\n```" },
    { written: "with more on its opening line", text: "Prose.\n\n```next_questions {1}\nWhy?\n```" },
    { written: "within a list", text: "Prose.\n\n- ```next_questions\n  Why?\n  ```" },
    { written: "within a quote", text: "Prose.\n\n> ```next_questions\n> Why?\n> ```" },
    { written: "with no blank line before it", text: "Prose.\n```next_questions\nWhy?\n```" },
    { written: "and not closed yet", text: "Prose.\n\n```next_questions\nWhy?" },
    { written: "as far as a part of its name", text: "Prose.\n\n```next_que" },
    { written: "as far as its marks, in a list", text: "Prose.\n\n- ```" }
  ])("holds no fence the host hides, written $written", ({ text }) => {
    expect(shown(text)).toBe("Prose.");
  });

  it.each([
    { what: "a fence with a renderer, one that is a code block, one nobody named", text: "```mermaid\ngraph TD\n```\n\n```sql\nselect 1\n```\n\n```py\nx = 1\n```\n" },
    { what: "a longer fence that shows a hidden one", text: "Prose.\n\n````markdown\n```next_questions\nWhy?\n```\n````" },
    { what: "code only indented", text: "Prose.\n\n    ```next_questions\n    Why?\n    ```" },
    { what: "the language's name elsewhere", text: "next_questions\n\n```sql\nselect next_questions\n```\n" },
    { what: "a fence that ends in its opening line, of a language none hidden begins with", text: "Prose.\n\n```sql" },
    { what: "Windows's line ends, with none to hide", text: "next_questions\r\n\r\n```sql\r\nselect 1\r\n```\r\n" }
  ])("holds $what as it was written", ({ text }) => {
    const message = reply(text);

    expect(shownMessage(message, HIDDEN)).toBe(message);
  });

  it.each([
    { between: "paragraphs with no blank line", text: "One.\n```next_questions\nWhy?\n```\nTwo." },
    { between: "paragraphs a blank line apart", text: "One.\n\n```next_questions\nWhy?\n```\n\nTwo." },
    { between: "paragraphs, and two of them", text: "One.\n\n```next_questions\nWhy?\n```\n\n```next_questions\nHow?\n```\nTwo." }
  ])("keeps $between apart where such a fence stood", ({ text }) => {
    expect(shown(text)).toBe("One.\n\nTwo.");
  });

  it.each([
    {
      where: "last in a list item",
      text: "- One.\n  ```next_questions\n  Why?\n  ```\n- Two.",
      left: "- One.\n- Two."
    },
    {
      where: "first in a list item",
      text: "- ```next_questions\n  Why?\n  ```\n  One.\n- Two.",
      left: "- One.\n- Two."
    },
    {
      where: "first in a numbered item, a blank line before the rest",
      text: "10. ```next_questions\n    Why?\n    ```\n\n    One.",
      left: "10. One."
    },
    {
      where: "between two paragraphs of a list item",
      text: "- One.\n  ```next_questions\n  Why?\n  ```\n  Two.",
      left: "- One.\n\n  Two."
    },
    {
      where: "all of a list item",
      text: "- One.\n- ```next_questions\n  Why?\n  ```\n- Two.",
      left: "- One.\n- Two."
    },
    {
      where: "all of one, with blank lines between the items",
      text: "- One.\n\n- ```next_questions\n  Why?\n  ```\n\n- Two.",
      left: "- One.\n\n- Two."
    },
    {
      where: "all of one, and not closed",
      text: "- One.\n- ```next_questions\n  Why?\n- Two.",
      left: "- One.\n- Two."
    },
    {
      where: "all of the last item, and not closed",
      text: "- One.\n- ```next_questions\n  Why?\n\nTwo.",
      left: "- One.\n\nTwo."
    },
    {
      where: "first in a quote",
      text: "> ```next_questions\n> Why?\n> ```\n> One.",
      left: "> One."
    },
    {
      where: "between two paragraphs of a quote",
      text: "> One.\n> ```next_questions\n> Why?\n> ```\n> Two.",
      left: "> One.\n>\n> Two."
    },
    {
      where: "last in a quote, prose on the line after",
      text: "> One.\n> ```next_questions\n> Why?\n> ```\nTwo.",
      left: "> One.\n\nTwo."
    },
    {
      where: "in a list in a quote",
      text: "> - One.\n>   ```next_questions\n>   Why?\n>   ```\n\nTwo.",
      left: "> - One.\n\nTwo."
    },
    {
      where: "in a footnote",
      text: "One.[^1]\n\n[^1]: Two.\n\n    ```next_questions\n    Why?\n    ```\n\nThree.",
      left: "One.[^1]\n\n[^1]: Two.\n\nThree."
    }
  ])("keeps what it stood among as it was, $where", ({ text, left }) => {
    expect(shown(text)).toBe(left);
  });

  it("keeps the parts nothing is taken out of, and what is no prose of the model's", () => {
    const message = reply("One.", "Two.\n\n```next_questions\nWhy?\n```");
    const question: UiMessage = { role: "user", parts: [{ type: "text", text: "```next_questions\nWhy?\n```" }] };

    expect(shownMessage(message, HIDDEN).parts[0]).toBe(message.parts[0]);
    expect(shownMessage(question, HIDDEN)).toBe(question);
  });
});
