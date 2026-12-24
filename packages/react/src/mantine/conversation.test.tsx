import type { UiMessage } from "@coldsmirk/drawboy-core";

import { act, fireEvent, screen, within } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { approvalOf, DONE, toolCall } from "../calls.testing";
import { Conversation } from "./conversation";
import { assistantMessage, fakeClient, renderWithAssistant, waitingApproval } from "./testing";

const user: UiMessage = { role: "user", parts: [{ type: "text", text: "Save a note." }] };

function toolReply(title: string): UiMessage {
  return assistantMessage([
    { type: "step_start" },
    toolCall("call_1", "save_note", DONE, { input: { title }, interactions: [approvalOf({ title }, { approved: true })] })
  ]);
}

function textReply(text: string): UiMessage {
  return assistantMessage([{ type: "step_start" }, { type: "text", text }]);
}

// A long conversation: `turns` exchanges of a question and a text reply.
function exchanges(turns: number): UiMessage[] {
  return Array.from({ length: turns }, (_, turn) => [
    { role: "user", parts: [{ type: "text", text: `Question ${turn}` }] } satisfies UiMessage,
    textReply(`Answer ${turn}`)
  ]).flat();
}

/**
 * Past the end of any transcript here.
 */
const FAR_DOWN = 1_000_000;

// jsdom never scrolls: the scroller is moved by hand, and told so.
function scrollTo(container: HTMLElement, top: number): void {
  const viewport = container.querySelector<HTMLElement>("[data-scrollarea-viewport]")!;

  Object.defineProperty(viewport, "scrollTop", { configurable: true, value: top });
  fireEvent.scroll(viewport);
}

// jsdom sees nothing: what is on view is said by hand.
function observeIntersections(): { report: (element: Element, isIntersecting: boolean) => void } {
  const observers = new Map<Element, IntersectionObserverCallback>();

  vi.stubGlobal("IntersectionObserver", class {
    readonly #callback: IntersectionObserverCallback;

    constructor(callback: IntersectionObserverCallback) {
      this.#callback = callback;
    }

    observe(element: Element) {
      observers.set(element, this.#callback);
    }

    disconnect() {
      for (const [element, callback] of observers) {
        if (callback === this.#callback) {
          observers.delete(element);
        }
      }
    }
  });

  return {
    report: (element, isIntersecting) => {
      observers.get(element)?.([{ isIntersecting } as IntersectionObserverEntry], {} as IntersectionObserver);
    }
  };
}

describe("Conversation", () => {
  it("is a labelled message list, and shows the wait before the first output", () => {
    const client = fakeClient({ status: "sending", messages: [user] });

    renderWithAssistant(<Conversation />, client);

    const list = screen.getByRole("list", { name: "AI assistant" });

    expect(within(list).getByRole("listitem")).toHaveAttribute("aria-setsize", "1");
    expect(screen.getByText("Thinking…")).toBeInTheDocument();
  });

  it("shows the wait between rounds, and the retry a provider hiccup causes", () => {
    const client = fakeClient({ status: "streaming", messages: [user, toolReply("hello")] });

    renderWithAssistant(<Conversation />, client);

    // A settled call with the next round not begun: the model is working.
    expect(screen.getByText("Thinking…")).toBeInTheDocument();

    act(() => client.setState({
      retry: {
        attempt: 2,
        max_attempts: 4,
        delay_ms: 1000,
        code: "overloaded"
      }
    }));

    expect(screen.getByText("The provider is overloaded — retrying (2/4)…")).toBeInTheDocument();
  });

  it("marks the streaming reply busy and offers copy only once it settles", () => {
    const client = fakeClient({ status: "streaming", messages: [user, textReply("Done.")] });
    const { container } = renderWithAssistant(<Conversation />, client);

    expect(container.querySelector("[aria-busy=\"true\"]")).not.toBeNull();
    expect(screen.queryByRole("button", { name: "Copy" })).not.toBeInTheDocument();

    act(() => client.setState({ status: "idle" }));

    expect(container.querySelector("[aria-busy=\"true\"]")).toBeNull();
  });

  it("says that a reply is at work while what is written is the host's alone", () => {
    const client = fakeClient({ status: "streaming", messages: [user, textReply("```next_questions\nWhy?")] });

    renderWithAssistant(<Conversation />, client, { fenceRenderers: { next_questions: "hidden" } });

    expect(screen.getByText("Thinking…")).toBeInTheDocument();
  });

  it("says a reply runs elsewhere while the view watches it", () => {
    const client = fakeClient({ status: "observing", messages: [user] });

    renderWithAssistant(<Conversation />, client);

    expect(screen.getByText(/A reply is in progress in this conversation/)).toBeInTheDocument();
  });

  it("makes only the tail a live region", () => {
    const client = fakeClient({ messages: [user, textReply("Done.")] });

    renderWithAssistant(<Conversation />, client);

    const [question, answer] = screen.getAllByRole("listitem");

    expect(question).not.toHaveAttribute("aria-live");
    expect(answer).toHaveAttribute("aria-live", "polite");
  });

  it("keeps one conversation's view state out of another's", async () => {
    const client = fakeClient({ sessionId: "a", messages: [user, toolReply("in a")] });

    renderWithAssistant(<Conversation />, client);

    const header = screen.getByRole("button", { expanded: false });

    fireEvent.click(header);
    expect(header).toHaveAttribute("aria-expanded", "true");
    expect(await screen.findByText("title")).toBeInTheDocument();

    // The same shape in another session starts collapsed.
    act(() => client.setState({ sessionId: "b", messages: [user, toolReply("in b")] }));

    expect(screen.getByRole("button", { expanded: false })).toBeInTheDocument();
    expect(screen.queryByText("title")).not.toBeInTheDocument();
  });

  it("mounts only the messages near the viewport", () => {
    const messages = exchanges(20);
    const client = fakeClient({ messages });
    const { container } = renderWithAssistant(<Conversation />, client);

    const mounted = screen.getAllByRole("listitem");

    expect(mounted.length).toBeLessThan(messages.length);
    expect(mounted[0]).toHaveAttribute("aria-setsize", String(messages.length));
    expect(screen.getByText("Question 0")).toBeInTheDocument();
    expect(screen.queryByText("Answer 19")).not.toBeInTheDocument();

    scrollTo(container, FAR_DOWN);

    expect(screen.queryByText("Question 0")).not.toBeInTheDocument();
    expect(screen.getByText("Answer 19")).toBeInTheDocument();
  });

  it("keeps the message holding the focus mounted until the focus moves on", () => {
    const client = fakeClient({ messages: [user, toolReply("first"), ...exchanges(20), user, toolReply("latest")] });
    const { container } = renderWithAssistant(<Conversation />, client);
    const first = screen.getByRole("button", { expanded: false });

    // A keyboard reader on the first tool card; the transcript scrolls to the latest message.
    act(() => first.focus());
    scrollTo(container, FAR_DOWN);

    expect(first).toHaveFocus();
    expect(screen.queryByText("Question 0")).not.toBeInTheDocument();

    act(() => screen.getAllByRole("button", { expanded: false }).at(-1)!.focus());

    expect(first).not.toBeInTheDocument();
  });

  it("keeps the messages a text selection starts and ends in mounted", () => {
    const client = fakeClient({ messages: exchanges(20) });
    const { container } = renderWithAssistant(<Conversation />, client);

    act(() => {
      document.getSelection()!.selectAllChildren(screen.getByText("Question 0"));
      document.dispatchEvent(new Event("selectionchange"));
    });
    scrollTo(container, FAR_DOWN);

    expect(screen.getByText("Question 0")).toBeInTheDocument();
    expect(screen.queryByText("Question 1")).not.toBeInTheDocument();

    act(() => {
      document.getSelection()!.removeAllRanges();
      document.dispatchEvent(new Event("selectionchange"));
    });

    expect(screen.queryByText("Question 0")).not.toBeInTheDocument();
  });

  it("gives the place a rolled-back send vacated to the next message afresh", () => {
    const long = `\`\`\`js\n${Array.from({ length: 20 }, (_, at) => `console.log(${at});`).join("\n")}\n\`\`\``;
    const client = fakeClient({ messages: [user, textReply(long)] });

    renderWithAssistant(<Conversation />, client);

    fireEvent.click(screen.getByText("Show full code"));
    expect(screen.getByText("Show full code")).toHaveAttribute("data-hidden", "true");

    // The send is rolled back, and the next one lands in the same places.
    act(() => client.setState({ messages: [] }));
    act(() => client.setState({ messages: [user, textReply(long)] }));

    expect(screen.getByText("Show full code")).not.toHaveAttribute("data-hidden");
  });

  it("keeps the reader's choices in a message scrolled away and back", async () => {
    const client = fakeClient({ messages: [user, toolReply("kept"), ...exchanges(20)] });
    const { container } = renderWithAssistant(<Conversation />, client);

    fireEvent.click(screen.getByRole("button", { expanded: false }));
    expect(await screen.findByText("title")).toBeInTheDocument();

    scrollTo(container, FAR_DOWN);
    expect(screen.queryByText("title")).not.toBeInTheDocument();

    scrollTo(container, 0);
    expect(screen.getByRole("button", { expanded: true })).toBeInTheDocument();
    expect(screen.getByText("title")).toBeInTheDocument();
  });

  it("says nothing of a wait a line at the tail says itself, nor while a card waits", () => {
    const running = assistantMessage([
      toolCall("call_1", "find_notes"),
      { type: "step_start" }
    ]);
    const client = fakeClient({ status: "streaming", messages: [user, running] });

    renderWithAssistant(<Conversation />, client);
    expect(screen.getAllByText("Thinking…")).toHaveLength(1);

    act(() => client.setState(waitingApproval({ title: "milk" })));
    expect(screen.queryByText("Thinking…")).not.toBeInTheDocument();
  });

  it("says that it works, and not at what, while what runs is hidden", () => {
    const hidden = toolCall("call_1", "find_notes", { state: "input_available" });
    const prose = { type: "text", text: "Let me look." } as const;
    const client = fakeClient({ status: "streaming", messages: [user, assistantMessage([prose, hidden])] });
    const { container } = renderWithAssistant(<Conversation />, client, { defaultTool: { display: "hidden" }, showReasoning: false });

    expect(screen.getAllByText("Thinking…")).toHaveLength(1);
    expect(container).not.toHaveTextContent("find_notes");

    act(() => client.setState({ messages: [user, assistantMessage([prose, { type: "reasoning", text: "Hm, notes." }])] }));
    expect(screen.getAllByText("Thinking…")).toHaveLength(1);
    expect(container).not.toHaveTextContent("Hm, notes.");

    act(() => client.setState({
      messages: [
        user,
        assistantMessage([
          prose,
          {
            ...hidden,
            state: "output_available",
            output: {}
          },
          { type: "text", text: "Found" }
        ])
      ]
    }));
    expect(screen.queryByText("Thinking…")).not.toBeInTheDocument();
  });

  it("keeps a card that waits mounted, with what the user did in it, wherever the transcript scrolls", () => {
    const { messages = [], ...waiting } = waitingApproval({ title: "milk" });
    const client = fakeClient({ ...waiting, messages: [...exchanges(20), ...messages] });
    const { container } = renderWithAssistant(<Conversation />, client, {
      tools: { save_note: { card: () => <input aria-label="Reason" /> } }
    });

    scrollTo(container, FAR_DOWN);
    fireEvent.change(screen.getByLabelText("Reason"), { target: { value: "half typed" } });
    scrollTo(container, 0);

    expect(screen.getByText("Question 0")).toBeInTheDocument();
    expect(screen.queryByText("Answer 19")).not.toBeInTheDocument();
    expect(screen.getByLabelText("Reason")).toHaveValue("half typed");
  });

  it("lets assistive technology read a card while it waits: a turn parked on the user is not busy", () => {
    const { pendingInteraction, ...waiting } = waitingApproval({ title: "milk" });
    const client = fakeClient(waiting);
    const { container } = renderWithAssistant(<Conversation />, client);

    expect(container.querySelector("[aria-busy=\"true\"]")).not.toBeNull();
    act(() => client.setState({ pendingInteraction }));
    expect(container.querySelector("[aria-busy=\"true\"]")).toBeNull();
    act(() => client.setState({ pendingInteraction: null }));
    expect(container.querySelector("[aria-busy=\"true\"]")).not.toBeNull();
  });

  it("announces a card that waits, and leads to it wherever it is out of view", async () => {
    const observed = observeIntersections();
    const { messages = [], ...waiting } = waitingApproval({ title: "milk" });
    const client = fakeClient({ ...waiting, messages: [...exchanges(20), ...messages] });
    const { container } = renderWithAssistant(
      <>
        <input aria-label="Elsewhere" />
        <Conversation />
      </>,
      client
    );

    expect(screen.getByRole("status")).toHaveTextContent("Waiting for your confirmation");

    const viewport = container.querySelector<HTMLElement>("[data-scrollarea-viewport]")!;

    Object.defineProperty(viewport, "scrollHeight", { configurable: true, value: 10_000 });
    act(() => screen.getByLabelText("Elsewhere").focus());
    scrollTo(container, 0);
    expect(await screen.findByRole("button", { name: "Jump to latest" })).toBeInTheDocument();

    // With no scroll of the reader's, as when a card appears below them.
    const card = screen.getByRole("region", { name: "Waiting for your confirmation" });

    act(() => observed.report(card, false));
    fireEvent.click(screen.getByRole("button", { name: "Waiting for your confirmation" }));
    expect(card).toHaveFocus();

    act(() => observed.report(card, true));
    expect(screen.getByRole("button", { name: "Jump to latest" })).toBeInTheDocument();
  });
});
