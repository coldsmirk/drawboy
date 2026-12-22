import type { ToolPart } from "@coldsmirk/drawboy-core";

import type { ToolCardProps } from "../faces";
import type { FakeClient } from "./testing";

import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { OVERWRITE, questionsOf } from "../calls.testing";
import { useAssistantSelector } from "../context";
import { useWaitingCard } from "../waiting-card";
import { CallCard } from "./call-card";
import { fakeClient, renderWithAssistant, STATUS, waitingApproval, waitingOn } from "./testing";

const APPROVAL = waitingApproval({ title: "hi" });
const QUESTION = waitingOn(questionsOf([OVERWRITE]), "ask_question");

function Card({ call }: { call: ToolPart }) {
  const waiting = useWaitingCard(call);

  return waiting && <CallCard call={call} waiting={waiting} />;
}

// The card as the transcript draws it, at the call that waits.
function Waiting() {
  const call = useAssistantSelector(({ messages }) => messages
    .flatMap(message => message.role === "assistant" ? message.parts : [])
    .find(part => part.type === "tool"));

  return call && <Card call={call} />;
}

function show(client: FakeClient, overrides: Parameters<typeof renderWithAssistant>[2] = {}) {
  return renderWithAssistant(<Waiting />, client, overrides);
}

describe("ApprovalCard", () => {
  it("answers the approval verdicts through the client", () => {
    const client = fakeClient(APPROVAL);

    show(client, { tools: { save_note: { label: "保存笔记" } } });
    // The button is named by the act.
    fireEvent.click(screen.getByRole("button", { name: "保存笔记" }));
    expect(client.answered).toEqual([{ id: "i1", answer: { approved: true } }]);
  });

  it("shows what it asks about by name, never as JSON", () => {
    show(fakeClient(APPROVAL));

    // Once: the head guesses no subject the arguments already say.
    expect(screen.getAllByText("hi")).toHaveLength(1);
    expect(screen.getByText("title").nextElementSibling).toHaveTextContent("hi");
    expect(screen.getByRole("region")).not.toHaveTextContent("{");
  });

  it("shows the host's own detail of the call, and names the act from its arguments", () => {
    show(fakeClient(APPROVAL), {
      tools: {
        save_note: {
          label: ({ input }) => `Save ${(input as { title: string }).title}`,
          detail: ({ call, waiting }) => <p>{`${waiting?.interaction.kind}: ${(call.input as { title: string }).title}`}</p>
        }
      }
    });

    expect(screen.getByText("approval: hi")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save hi" })).toBeInTheDocument();
  });

  it("names what the call changes in the host's terms", () => {
    const client = fakeClient(waitingApproval({ id: "n-42" }));

    show(client, {
      tools: {
        save_note: {
          label: "保存笔记",
          subject: ({ call }) => `《周报》（${(call.input as { id: string }).id}）`
        }
      }
    });

    expect(screen.getByText("《周报》（n-42）")).toBeInTheDocument();
  });

  it("goes inert while its answer travels, and takes focus when it appears", () => {
    const client = fakeClient({ ...APPROVAL, answering: true });

    show(client);

    const region = screen.getByRole("region", { name: "Waiting for your confirmation" });

    expect(region).toHaveFocus();
    expect(screen.getByRole("button", { name: "Approve" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Deny" })).toBeDisabled();
  });
});

describe("QuestionCard", () => {
  it("gates submission until every question has a real answer", () => {
    const client = fakeClient(QUESTION);

    show(client);

    const submit = screen.getByRole("button", { name: /Submit answers/ });

    expect(submit).toBeDisabled();

    fireEvent.click(screen.getByRole("radio", { name: "覆盖" }));
    expect(submit).toBeEnabled();

    fireEvent.click(submit);
    expect(client.answered).toEqual([{ id: "i2", answer: { answers: [{ question_id: "q1", selected: ["overwrite"] }] } }]);
  });

  it("requires text for the built-in free-text choice and sends it as the answer", () => {
    const client = fakeClient(QUESTION);

    show(client);

    fireEvent.click(screen.getByRole("radio", { name: /Other/ }));
    const submit = screen.getByRole("button", { name: /Submit answers/ });

    expect(submit).toBeDisabled();

    fireEvent.change(screen.getByPlaceholderText(/Type your answer/), {
      target: { value: "都不要" }
    });
    expect(submit).toBeEnabled();

    fireEvent.click(submit);
    expect(client.answered).toEqual([
      {
        id: "i2",
        answer: {
          answers: [
            {
              question_id: "q1",
              selected: [],
              text: "都不要"
            }
          ]
        }
      }
    ]);
  });

  it("sends the options ticked and the words typed together, where several may be chosen", () => {
    const client = fakeClient(waitingOn(questionsOf([{ ...OVERWRITE, multi_select: true }]), "ask_question"));

    show(client);
    fireEvent.click(screen.getByRole("checkbox", { name: /新建/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Other/ }));
    fireEvent.change(screen.getByPlaceholderText(/Type your answer/), { target: { value: " 放进购物清单 " } });
    fireEvent.click(screen.getByRole("button", { name: /Submit answers/ }));

    expect(client.answered.map(({ answer }) => answer)).toEqual([
      {
        answers: [
          {
            question_id: "q1",
            selected: ["create"],
            text: "放进购物清单"
          }
        ]
      }
    ]);
  });

  it("tells apart an option named as the kit's own free-text row", () => {
    const client = fakeClient(waitingOn(questionsOf([{ ...OVERWRITE, options: [{ id: "other", label: "Another notebook" }] }]), "ask_question"));

    show(client);
    fireEvent.click(screen.getByRole("radio", { name: "Another notebook" }));

    expect(screen.queryByPlaceholderText(/Type your answer/)).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Submit answers/ }));
    expect(client.answered.map(({ answer }) => answer)).toEqual([{ answers: [{ question_id: "q1", selected: ["other"] }] }]);
  });

  it("asks a question without options in words alone", () => {
    const client = fakeClient(waitingOn(questionsOf([{ ...OVERWRITE, options: [] }]), "ask_question"));

    show(client);
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
    fireEvent.change(screen.getByRole("textbox", { name: "覆盖还是新建？" }), { target: { value: "都不要" } });
    fireEvent.click(screen.getByRole("button", { name: /Submit answers/ }));

    expect(client.answered.map(({ answer }) => answer)).toEqual([
      {
        answers: [
          {
            question_id: "q1",
            selected: [],
            text: "都不要"
          }
        ]
      }
    ]);
  });

  it("holds an answer to the server's size limit", async () => {
    const client = fakeClient(QUESTION, {
      ...STATUS,
      limits: { ...STATUS.limits, max_answer_bytes: 120 }
    });

    show(client);
    fireEvent.click(screen.getByRole("radio", { name: /Other/ }));
    fireEvent.change(screen.getByPlaceholderText(/Type your answer/), {
      target: { value: "很长的回答".repeat(20) }
    });

    expect(await screen.findByText(/The answers are too long/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Submit answers/ })).toBeDisabled();
  });

  it("keeps its drafts when an answer does not go through", () => {
    const client = fakeClient(QUESTION);

    show(client);
    fireEvent.click(screen.getByRole("radio", { name: /新建/ }));

    // The answer travels, then fails: the card never left, so the choice stands.
    act(() => client.setState({ answering: true }));
    act(() => client.setState({ answering: false }));

    expect(screen.getByRole("radio", { name: /新建/ })).toBeChecked();
  });
});

function Mine({ call, waiting }: ToolCardProps) {
  return <p>{`${call.name} ${waiting.interaction.id}`}</p>;
}

function Broken(): never {
  throw new Error("host bug");
}

describe("the host's card", () => {
  it("stands in the kit's place, a tool's own before the default's", () => {
    const { unmount } = show(fakeClient(QUESTION), { defaultTool: { card: Mine } });

    expect(screen.getByText("ask_question i2")).toBeInTheDocument();
    unmount();

    show(fakeClient(APPROVAL), { defaultTool: { card: Broken }, tools: { save_note: { card: Mine } } });
    expect(screen.getByText("save_note i1")).toBeInTheDocument();
  });

  it("gives way to the kit's where it throws", () => {
    show(fakeClient(APPROVAL), { tools: { save_note: { card: Broken } } });

    expect(screen.getByRole("button", { name: "Approve" })).toBeInTheDocument();
  });

  it("answers the card it was drawn for, and hears what became of it", async () => {
    const client = fakeClient(APPROVAL);
    const heard = vi.fn();

    client.answerOutcome = "stale";
    show(client, {
      defaultTool: {
        card: ({ waiting }) => (
          <button
            type="button"
            onClick={() => {
              void waiting.answer({ approved: false, reason: "Not today" }).then(heard);
            }}
          >
            No
          </button>
        )
      }
    });
    fireEvent.click(screen.getByRole("button", { name: "No" }));

    await vi.waitFor(() => expect(heard).toHaveBeenCalledWith("stale"));
    expect(client.answered).toEqual([{ id: "i1", answer: { approved: false, reason: "Not today" } }]);
  });
});
