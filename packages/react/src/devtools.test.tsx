import type { Frame, SessionDetail, UiMessage } from "@coldsmirk/drawboy-core";

import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { AssistantDevtools, firstDifference, turnExport } from "./devtools";
import { assistantMessage, fakeClient, renderWithAssistant } from "./testing";

const question: UiMessage = { role: "user", parts: [{ type: "text", text: "Hi." }] };
const answer = assistantMessage([{ type: "step_start" }, { type: "text", text: "Hello there." }]);

const TURN: Frame[] = [
  {
    type: "turn_start",
    session_id: "s1",
    message_id: "m1",
    position: 0
  },
  { type: "step_start" },
  { type: "text_start", id: "t1" },
  {
    type: "text_delta",
    id: "t1",
    delta: "Hello"
  },
  {
    type: "text_delta",
    id: "t1",
    delta: " there."
  },
  { type: "text_end", id: "t1" },
  { type: "step_end" },
  { type: "finish", reason: "stop" }
];

function detail(messages: UiMessage[]): SessionDetail {
  return {
    id: "s1",
    title: "Hi.",
    created_at: "2026-09-29T00:00:00Z",
    updated_at: "2026-09-29T00:00:00Z",
    length: 2,
    since: 0,
    turn_active: false,
    turn_message_id: null,
    last_message_id: "m1",
    model: "deepseek/deepseek-v4-pro",
    messages,
    context: {
      tokens: null,
      window: 131_072,
      source: null
    }
  };
}

describe("AssistantDevtools", () => {
  it("logs a turn's frames, a run of deltas folded into one row", () => {
    const client = fakeClient({ sessionId: "s1", messages: [question] });

    renderWithAssistant(<AssistantDevtools />, client);

    act(() => {
      for (const [at, frame] of TURN.entries()) {
        client.logFrame({
          kind: "frame",
          frame,
          at: 1000 + at * 10
        });
      }

      client.logFrame({
        kind: "end",
        finished: true,
        at: 1100
      });
    });

    expect(screen.getByText("Turn 1 · 8 frames · 100 ms · finish: stop")).toBeInTheDocument();
    expect(screen.getByText("text_delta ×2")).toBeInTheDocument();
    expect(screen.getByText("12 chars · Hello there.")).toBeInTheDocument();

    fireEvent.click(screen.getByText("text_delta ×2"));
    expect(screen.getByText(/"delta": " there\."/)).toBeInTheDocument();
  });

  it("says a stream that broke off before its finish", () => {
    const client = fakeClient({ sessionId: "s1", messages: [question] });

    renderWithAssistant(<AssistantDevtools />, client);

    act(() => {
      client.logFrame({
        kind: "frame",
        frame: TURN[0]!,
        at: 1000
      });
      client.logFrame({
        kind: "end",
        finished: false,
        at: 1040
      });
    });

    expect(screen.getByText("Turn 1 · 1 frames · 40 ms · ended without finish")).toBeInTheDocument();
  });

  it("checks the view against the server's record of the session", async () => {
    const client = fakeClient({ sessionId: "s1", messages: [question, answer] });

    renderWithAssistant(<AssistantDevtools />, client);

    client.sessionDetails.set("s1", detail([question, answer]));
    fireEvent.click(screen.getByRole("button", { name: "Check against server" }));
    expect(await screen.findByText("In agreement with the server (2 messages).")).toBeInTheDocument();

    client.sessionDetails.set("s1", detail([question, assistantMessage([{ type: "step_start" }, { type: "text", text: "Hello!" }])]));
    fireEvent.click(screen.getByRole("button", { name: "Check against server" }));
    expect(await screen.findByText("Differs from the server at messages[1].parts[1].text.")).toBeInTheDocument();
  });
});

describe("turnExport", () => {
  it("holds the turn's frames and the messages it shows, in the fixtures' shape", () => {
    const turn = {
      id: 1,
      sessionId: "s1",
      from: 1,
      frames: TURN.map((frame, at) => { return { frame, at }; })
    };

    expect(turnExport(turn, [question, question, answer])).toEqual({ frames: TURN, messages: [question, answer] });
    expect(turnExport(turn, [question, question, answer, question], 3).messages).toEqual([question, answer]);
  });
});

describe("firstDifference", () => {
  it("names the first place two values part", () => {
    expect(firstDifference({ a: [1, { b: 2 }] }, { a: [1, { b: 2 }] }, "root")).toBeNull();
    expect(firstDifference({ a: [1, { b: 2 }] }, { a: [1, { b: 3 }] }, "root")).toBe("root.a[1].b");
    expect(firstDifference([1], [1, 2], "list")).toBe("list.length (1 here, 2 on the server)");
    expect(firstDifference({ a: 1 }, { a: 1, b: 2 }, "root")).toBe("root.b");
  });
});
