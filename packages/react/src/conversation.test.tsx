import type { UiMessage } from "@coldsmirk/drawboy-core";

import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { MessageList } from "./conversation";
import { assistantMessage, fakeClient, renderWithAssistant } from "./testing";

const user: UiMessage = { role: "user", parts: [{ type: "text", text: "Save a note." }] };

function toolReply(summary: string): UiMessage {
  return assistantMessage([
    { type: "step_start" },
    {
      type: "tool",
      tool_call_id: "call_1",
      name: "save_note",
      input: { title: summary },
      state: "output_available",
      summary: "{}"
    }
  ]);
}

describe("MessageList", () => {
  it("is a log region, and shows the wait before the first output", () => {
    const client = fakeClient({ status: "sending", messages: [user] });

    renderWithAssistant(<MessageList />, client);

    expect(screen.getByRole("log")).toBeInTheDocument();
    expect(screen.getByText("Thinking…")).toBeInTheDocument();
  });

  it("shows the wait between rounds, and the retry a provider hiccup causes", () => {
    const client = fakeClient({ status: "streaming", messages: [user, toolReply("hello")] });

    renderWithAssistant(<MessageList />, client);

    // A settled call with the next round not begun: the model is working.
    expect(screen.getByText("Thinking…")).toBeInTheDocument();

    act(() => client.setState({
      retry: {
        attempt: 2,
        maxAttempts: 4,
        delayMs: 1000,
        code: "overloaded"
      }
    }));

    expect(screen.getByText("The provider is overloaded — retrying (2/4)…")).toBeInTheDocument();
  });

  it("marks the streaming reply busy and offers copy only once it settles", () => {
    const reply = assistantMessage([{ type: "step_start" }, { type: "text", text: "Done." }]);
    const client = fakeClient({ status: "streaming", messages: [user, reply] });
    const { container } = renderWithAssistant(<MessageList />, client);

    expect(container.querySelector("[aria-busy=\"true\"]")).not.toBeNull();
    expect(screen.queryByRole("button", { name: "Copy" })).not.toBeInTheDocument();

    act(() => client.setState({ status: "idle" }));

    expect(container.querySelector("[aria-busy=\"true\"]")).toBeNull();
  });

  it("says a reply runs elsewhere while the view watches it", () => {
    const client = fakeClient({ status: "observing", messages: [user] });

    renderWithAssistant(<MessageList />, client);

    expect(screen.getByText(/A reply is in progress in this conversation/)).toBeInTheDocument();
  });

  it("keeps one conversation's view state out of another's", async () => {
    const client = fakeClient({ sessionId: "a", messages: [user, toolReply("in a")] });

    renderWithAssistant(<MessageList />, client);

    const header = screen.getByRole("button", { expanded: false });

    fireEvent.click(header);
    expect(header).toHaveAttribute("aria-expanded", "true");
    expect(await screen.findByText("Result")).toBeInTheDocument();

    // The same shape in another session starts collapsed.
    act(() => client.setState({ sessionId: "b", messages: [user, toolReply("in b")] }));

    expect(screen.getByRole("button", { expanded: false })).toBeInTheDocument();
    expect(screen.queryByText("Result")).not.toBeInTheDocument();
  });
});
