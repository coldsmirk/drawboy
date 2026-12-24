import type { UiMessage } from "@coldsmirk/drawboy-core";

import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { approvalOf, DONE, toolCall } from "../calls.testing";
import { Composer } from "./composer";
import { Message } from "./message";
import { assistantMessage, fakeClient, FLASH, PRO, renderWithAssistant, STATUS, waitingApproval } from "./testing";

describe("prose the host hides whole", () => {
  const AROUND = [
    toolCall("c1", "find_notes", DONE),
    { type: "text" as const, text: "```next_questions\nWhy?\n```" },
    toolCall("c2", "find_notes", DONE)
  ];

  it("takes no place among what is drawn, and parts no run of calls", () => {
    const { container } = renderWithAssistant(<Message live={false} message={assistantMessage(AROUND)} />, fakeClient(), { fenceRenderers: { next_questions: "hidden" } });

    expect(container.querySelector(".drawboy-markdown")).toBeNull();
    expect(container.querySelectorAll(":scope .drawboy-assistant > *")).toHaveLength(1);
  });
});

describe("Message part routing", () => {
  it("routes tool parts through a registered render when present", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Message
        live={false}
        message={assistantMessage([
          { type: "step_start" },
          toolCall("c1", "special_tool")
        ])}
      />,
      client,
      { tools: { special_tool: { render: ({ call }) => <div data-testid="custom-tool">{call.name}</div> } } }
    );

    expect(screen.getByTestId("custom-tool")).toHaveTextContent("special_tool");
  });

  it("falls back to the call's own line when a host renderer throws", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Message
        live={false}
        message={assistantMessage([
          toolCall("c1", "fragile_tool"),
          {
            type: "data",
            tool_call_id: "c1",
            data_type: "chart",
            payload: null
          },
          { type: "text", text: "Still here." }
        ])}
      />,
      client,
      {
        tools: {
          fragile_tool: {
            render: () => {
              throw new Error("host bug");
            }
          }
        },
        dataRenderers: {
          chart: () => {
            throw new Error("host bug");
          }
        }
      }
    );

    // The tool shows its own line, the data part a quiet note, and the rest renders on.
    expect(screen.getByText("fragile_tool")).toBeInTheDocument();
    expect(screen.getByText("This part could not be displayed.")).toBeInTheDocument();
    expect(screen.getByText("Still here.")).toBeInTheDocument();
  });

  it("renders notices from the locale, unknown codes included, and data through the sources convention", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Message
        live={false}
        message={assistantMessage([
          { type: "step_start" },
          {
            type: "data",
            tool_call_id: "c1",
            data_type: "sources",
            payload: [
              { title: "drawboy docs", url: "https://example.com" },
              { title: "not a link", url: "data:text/html,hi" }
            ]
          },
          { type: "notice", code: "tool_timeout" },
          { type: "notice", code: "from_the_future" as "cancelled" },
          {
            type: "error",
            code: "rate_limited",
            message: "server wording"
          },
          {
            type: "error",
            code: "commit_failed",
            message: "commit wording"
          },
          {
            type: "error",
            code: "from_the_future" as "other",
            message: "A newer server's words."
          }
        ])}
      />,
      client
    );

    expect(screen.getByText("drawboy docs")).toHaveAttribute("href", "https://example.com");
    expect(screen.queryByText("not a link")).not.toBeInTheDocument();
    expect(screen.getByText(/ran past its time budget/)).toBeInTheDocument();
    expect(screen.getByText("The reply stopped (from_the_future).")).toBeInTheDocument();
    // A failure is said in the UI's language; a code the locale lacks, in the server's words.
    expect(screen.getByText("The provider is rate limiting, so the reply stopped.")).toBeInTheDocument();
    expect(screen.getByText(/could not be saved and may be missing/)).toBeInTheDocument();
    expect(screen.queryByText(/wording/)).not.toBeInTheDocument();
    expect(screen.getByText("A newer server's words.")).toBeInTheDocument();
  });
});

describe("a call that asks the user", () => {
  it("shows its card in its own place while it waits, and one line once it is answered", async () => {
    const client = fakeClient(waitingApproval({ title: "milk" }));
    const asked = client.getState().messages[1]!;
    const { rerender } = renderWithAssistant(<Message live message={asked} />, client, { tools: { save_note: { label: "Save note" } } });

    fireEvent.click(await screen.findByRole("button", { name: "Save note" }));
    expect(client.answered).toEqual([{ id: "i1", answer: { approved: true } }]);

    rerender(
      <Message
        live
        message={assistantMessage([toolCall("c1", "save_note", DONE, { input: { title: "milk" }, interactions: [approvalOf({}, { approved: true })] })])}
      />
    );

    expect(screen.queryByRole("region")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { expanded: false })).toHaveTextContent("Save notemilkDone");
  });

  it("puts what the user said in declining after it, as their own words", () => {
    const { container } = renderWithAssistant(
      <Message
        live={false}
        message={assistantMessage([
          toolCall("c1", "save_note", { state: "output_denied" }, {
            input: { title: "milk" },
            interactions: [approvalOf({}, { approved: false, reason: "Call it Shopping" })]
          }),
          { type: "text", text: "Here it is again." }
        ])}
      />,
      fakeClient()
    );
    const said = container.querySelector(".drawboy-user-bubble");

    expect(said).toHaveTextContent("Call it Shopping");
    expect(screen.getByText("Not done").compareDocumentPosition(said!)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(said!.compareDocumentPosition(screen.getByText("Here it is again."))).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  });
});

function offer(): HTMLElement | null {
  return screen.queryByRole("button", { name: "Ask again" });
}

describe("a turn that failed", () => {
  const question: UiMessage = { role: "user", parts: [{ type: "text", text: "Sync." }] };
  const failed = assistantMessage([
    {
      type: "error",
      code: "overloaded",
      message: "server wording"
    }
  ]);

  it("is asked again from its line, with the host's context", () => {
    const client = fakeClient({ messages: [question, failed] });

    renderWithAssistant(<Message live={false} message={failed} />, client, { getContext: () => "the notes page" });
    fireEvent.click(screen.getByRole("button", { name: "Ask again" }));

    expect(client.askedAgain).toBe(1);
    expect(client.contexts).toEqual(["the notes page"]);
  });

  it("offers it only as the latest word of an idle conversation, with an assistant to ask", () => {
    const client = fakeClient({ messages: [question, failed] });

    renderWithAssistant(<Message live={false} message={failed} />, client);

    expect(offer()).toBeInTheDocument();
    act(() => client.setState({ status: "sending" }));
    expect(offer()).not.toBeInTheDocument();
    act(() => client.setState({ status: "idle", messages: [question, failed, assistantMessage([{ type: "text", text: "Later." }])] }));
    expect(offer()).not.toBeInTheDocument();
    act(() => client.setState({ messages: [question, failed], assistant: { ...STATUS, enabled: false } }));
    expect(offer()).not.toBeInTheDocument();
  });

  it("is never offered where a call of the turn may have taken effect unseen", () => {
    const crashed = assistantMessage([
      toolCall("c1", "sync_remote", { state: "output_unknown" }),
      {
        type: "error",
        code: "overloaded",
        message: "server wording"
      }
    ]);
    const client = fakeClient({ messages: [question, crashed] });
    const { rerender } = renderWithAssistant(<Message live={false} message={crashed} />, client);

    expect(offer()).not.toBeInTheDocument();

    // An unknown end in a turn before is not this one's.
    act(() => client.setState({ messages: [question, crashed, question, failed] }));
    rerender(<Message live={false} message={failed} />);
    expect(offer()).toBeInTheDocument();
  });

  it("is not offered for a question the model now picked cannot be asked", () => {
    const pictured: UiMessage = { role: "user", parts: [{ type: "image", src: "data:image/png;base64,iVBORw0KGgo=" }] };
    const status = { ...STATUS, models: [PRO, FLASH] };
    const client = fakeClient({
      messages: [pictured, failed],
      assistant: status,
      model: FLASH.id
    }, status);

    renderWithAssistant(<Message live={false} message={failed} />, client);
    expect(offer()).toBeInTheDocument();
    act(() => client.selectModel(PRO.id));
    expect(offer()).not.toBeInTheDocument();
  });

  it("hands the focus to the composer as the turn begins", () => {
    const client = fakeClient({ messages: [question, failed] });

    renderWithAssistant(
      <>
        <Message live={false} message={failed} />
        <Composer />
      </>,
      client
    );
    act(() => offer()!.focus());
    act(() => client.setState({ status: "sending" }));

    expect(screen.getByRole("textbox")).toHaveFocus();
  });

  it.each([["cancelled", false], ["tool_timeout", false], ["length", false], ["shutdown", true], ["client_gone", true]] as const)(
    "reads a reply cut short by %s as one to ask again: %s",
    (code, again) => {
      const message = assistantMessage([{ type: "notice", code }]);

      renderWithAssistant(<Message live={false} message={message} />, fakeClient({ messages: [question, message] }));

      expect(offer() !== null).toBe(again);
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    }
  );
});
