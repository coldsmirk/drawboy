import type { PendingInteraction } from "@coldsmirk/drawboy-core";

import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { WaitingCard } from "./interaction-cards";
import { fakeClient, renderWithAssistant, STATUS } from "./testing";

const approval: PendingInteraction = {
  id: "i1",
  toolCallId: "c1",
  kind: "approval",
  name: "save_note",
  payload: { title: "hi" }
};

const question: PendingInteraction = {
  id: "i2",
  toolCallId: "c2",
  kind: "question",
  name: "ask_question",
  payload: {
    questions: [
      {
        question: "覆盖还是新建？",
        options: [{ label: "覆盖" }, { label: "新建", description: "保留原件" }],
        multi_select: false
      }
    ]
  }
};

describe("ApprovalCard", () => {
  it("answers the approval verdicts through the client", () => {
    const client = fakeClient({ pendingInteraction: approval });

    renderWithAssistant(<WaitingCard />, client, { tools: { save_note: { label: "保存笔记" } } });
    // The button is named by the act.
    fireEvent.click(screen.getByRole("button", { name: "保存笔记" }));
    expect(client.answered).toEqual([{ approved: true }]);
  });

  it("shows what it asks about by name, never as JSON", () => {
    renderWithAssistant(<WaitingCard />, fakeClient({ pendingInteraction: approval }));

    // Once: the head guesses no subject the arguments already say.
    expect(screen.getAllByText("hi")).toHaveLength(1);
    expect(screen.getByText("title").nextElementSibling).toHaveTextContent("hi");
    expect(screen.getByRole("region")).not.toHaveTextContent("{");
  });

  it("shows the host's own detail of the call, and names the act from its arguments", () => {
    renderWithAssistant(<WaitingCard />, fakeClient({ pendingInteraction: approval }), {
      tools: {
        save_note: {
          label: input => `Save ${(input as { title: string }).title}`,
          detail: part => <p>{`${part.asked}: ${(part.input as { title: string }).title}`}</p>
        }
      }
    });

    expect(screen.getByText("approval: hi")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save hi" })).toBeInTheDocument();
  });

  it("names what the call changes in the host's terms", () => {
    const client = fakeClient({ pendingInteraction: { ...approval, payload: { id: "n-42" } } });

    renderWithAssistant(<WaitingCard />, client, {
      tools: {
        save_note: {
          label: "保存笔记",
          subject: ({ input }) => <>{`《周报》（${(input as { id: string }).id}）`}</>
        }
      }
    });

    expect(screen.getByText("《周报》（n-42）")).toBeInTheDocument();
  });

  it("goes inert while its answer travels, and takes focus when it appears", () => {
    const client = fakeClient({ pendingInteraction: approval, answering: true });

    renderWithAssistant(<WaitingCard />, client);

    const region = screen.getByRole("region", { name: "Waiting for your confirmation" });

    expect(region).toHaveFocus();
    expect(screen.getByRole("button", { name: "Do it" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Don't" })).toBeDisabled();
  });
});

describe("QuestionCard", () => {
  it("gates submission until every question has a real answer", () => {
    const client = fakeClient({ pendingInteraction: question });

    renderWithAssistant(<WaitingCard />, client);

    const submit = screen.getByRole("button", { name: /Submit answers/ });

    expect(submit).toBeDisabled();

    fireEvent.click(screen.getByRole("radio", { name: "覆盖" }));
    expect(submit).toBeEnabled();

    fireEvent.click(submit);
    expect(client.answered).toEqual([{ answers: [{ question: "覆盖还是新建？", selected: ["覆盖"] }] }]);
  });

  it("requires text for the built-in free-text choice and sends it as the answer", () => {
    const client = fakeClient({ pendingInteraction: question });

    renderWithAssistant(<WaitingCard />, client);

    fireEvent.click(screen.getByRole("radio", { name: /Other/ }));
    const submit = screen.getByRole("button", { name: /Submit answers/ });

    expect(submit).toBeDisabled();

    fireEvent.change(screen.getByPlaceholderText(/Type your answer/), {
      target: { value: "都不要" }
    });
    expect(submit).toBeEnabled();

    fireEvent.click(submit);
    expect(client.answered).toEqual([{ answers: [{ question: "覆盖还是新建？", selected: ["都不要"] }] }]);
  });

  it("holds an answer to the server's size limit", async () => {
    const client = fakeClient({ pendingInteraction: question }, {
      ...STATUS,
      limits: { ...STATUS.limits, max_answer_bytes: 120 }
    });

    renderWithAssistant(<WaitingCard />, client);
    fireEvent.click(screen.getByRole("radio", { name: /Other/ }));
    fireEvent.change(screen.getByPlaceholderText(/Type your answer/), {
      target: { value: "很长的回答".repeat(20) }
    });

    expect(await screen.findByText(/The answers are too long/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Submit answers/ })).toBeDisabled();
  });

  it("keeps its drafts when an answer does not go through", () => {
    const client = fakeClient({ pendingInteraction: question });

    renderWithAssistant(<WaitingCard />, client);
    fireEvent.click(screen.getByRole("radio", { name: /新建/ }));

    // The answer travels, then fails: the card never left, so the choice stands.
    act(() => client.setState({ answering: true }));
    act(() => client.setState({ answering: false }));

    expect(screen.getByRole("radio", { name: /新建/ })).toBeChecked();
  });

  it("routes through the host's card for the kind", () => {
    const client = fakeClient({ pendingInteraction: question });

    renderWithAssistant(<WaitingCard />, client, {
      interactionRenderers: {
        question: card => <div data-testid="kind-card">{card.name}</div>
      }
    });
    expect(screen.getByTestId("kind-card")).toHaveTextContent("ask_question");
  });

  it("prefers the tool's own card, and falls back to the default when a host card throws", () => {
    const client = fakeClient({ pendingInteraction: approval });

    renderWithAssistant(<WaitingCard />, client, {
      tools: {
        save_note: {
          interaction: () => {
            throw new Error("host bug");
          }
        }
      },
      interactionRenderers: {
        approval: () => <div data-testid="kind-card" />
      }
    });

    expect(screen.queryByTestId("kind-card")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Do it" })).toBeInTheDocument();
  });
});
