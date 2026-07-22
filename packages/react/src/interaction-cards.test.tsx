import { fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { InteractionCard } from "./interaction-cards";
import { fakeClient, renderWithAssistant } from "./testing";

describe("ApprovalCard", () => {
  it("answers the approval verdicts through the client", () => {
    const client = fakeClient({
      pendingInteraction: {
        id: "i1",
        toolCallId: "c1",
        kind: "approval",
        name: "save_note",
        payload: { title: "hi" }
      }
    });

    renderWithAssistant(<InteractionCard />, client, { tools: { save_note: { label: "保存笔记" } } });
    expect(screen.getByText(/保存笔记/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Approve/ }));
    expect(client.answered).toEqual([{ approved: true }]);
  });
});

describe("QuestionCard", () => {
  const pending = {
    id: "i2",
    toolCallId: "c2",
    kind: "question" as const,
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

  it("gates submission until every question has a real answer", () => {
    const client = fakeClient({ pendingInteraction: pending });

    renderWithAssistant(<InteractionCard />, client);

    const submit = screen.getByRole("button", { name: /Submit answers/ });

    expect(submit).toBeDisabled();

    fireEvent.click(screen.getByRole("radio", { name: "覆盖" }));
    expect(submit).toBeEnabled();

    fireEvent.click(submit);
    expect(client.answered).toEqual([{ answers: [{ question: "覆盖还是新建？", selected: ["覆盖"] }] }]);
  });

  it("requires text for the built-in free-text choice and sends it as the answer", () => {
    const client = fakeClient({ pendingInteraction: pending });

    renderWithAssistant(<InteractionCard />, client);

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

  it("routes through a host interactionRenderer when registered", () => {
    const client = fakeClient({ pendingInteraction: pending });

    renderWithAssistant(<InteractionCard />, client, {
      interactionRenderers: {
        question: card => <div data-testid="custom-card">{card.name}</div>
      }
    });

    expect(screen.getByTestId("custom-card")).toHaveTextContent("ask_question");
  });
});
