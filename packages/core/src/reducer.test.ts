import type { Frame, UiMessage } from "./protocol";
import type { TurnReduction } from "./reducer";

import { describe, expect, it } from "vitest";

import { appendNotice, applyFrame, settleInterrupted, startTurn, userMessage } from "./reducer";

function reduce(frames: Frame[], history: UiMessage[] = []): TurnReduction {
  return frames.reduce((reduction, frame) => applyFrame(reduction, frame), startTurn(history, userMessage("go")));
}

function assistant(reduction: TurnReduction): UiMessage {
  const last = reduction.messages.at(-1);

  expect(last?.role).toBe("assistant");

  return last as UiMessage;
}

describe("applyFrame", () => {
  it("opens the assistant message with its first part, and none without output", () => {
    expect(reduce([
      {
        type: "usage",
        used: 1,
        max: 2,
        source: "reported"
      }
    ]).messages).toEqual([userMessage("go")]);
    expect(assistant(reduce([{ type: "step_start" }]))).toEqual({ role: "assistant", parts: [{ type: "step_start" }] });
  });

  it("appends deltas to their own block by id", () => {
    const reduction = reduce([
      { type: "step_start" },
      { type: "reasoning_start", id: "b1" },
      {
        type: "reasoning_delta",
        id: "b1",
        delta: "think"
      },
      { type: "reasoning_end", id: "b1" },
      { type: "text_start", id: "b2" },
      {
        type: "text_delta",
        id: "b2",
        delta: "Hello"
      },
      {
        type: "text_delta",
        id: "b1",
        delta: " (late)"
      },
      {
        type: "text_delta",
        id: "b2",
        delta: ", world"
      }
    ]);

    expect(assistant(reduction)).toEqual({
      role: "assistant",
      parts: [
        { type: "step_start" },
        { type: "reasoning", text: "think (late)" },
        { type: "text", text: "Hello, world" }
      ]
    });
  });

  it("keeps a streamed call in its place and completes it there", () => {
    const reduction = reduce([
      { type: "step_start" },
      {
        type: "tool_input_start",
        id: "c1",
        name: "list_notes"
      },
      {
        type: "tool_input_delta",
        id: "c1",
        delta: "{"
      },
      { type: "text_start", id: "b1" },
      {
        type: "text_delta",
        id: "b1",
        delta: "while calling"
      },
      {
        type: "tool_input_available",
        id: "c1",
        name: "list_notes",
        input: {}
      }
    ]);

    expect(assistant(reduction)).toEqual({
      role: "assistant",
      parts: [
        { type: "step_start" },
        {
          type: "tool",
          tool_call_id: "c1",
          name: "list_notes",
          input: {},
          state: "input_available"
        },
        { type: "text", text: "while calling" }
      ]
    });
  });

  it("walks an approval through its states and settles it", () => {
    const frames: Frame[] = [
      { type: "step_start" },
      {
        type: "tool_input_available",
        id: "c1",
        name: "save_note",
        input: { title: "x" }
      },
      {
        type: "interaction_request",
        id: "i1",
        tool_call_id: "c1",
        kind: "approval",
        name: "save_note",
        payload: {}
      }
    ];
    const requested = reduce(frames);

    expect(assistant(requested)).toMatchObject({
      parts: [{ type: "step_start" }, { state: "approval_requested" }]
    });

    const answer: Frame[] = [
      {
        type: "interaction_resolved",
        id: "i1",
        tool_call_id: "c1"
      },
      {
        type: "tool_output_denied",
        id: "c1",
        name: "save_note",
        summary: "{\"error\":\"declined\"}"
      }
    ];
    const settled = answer.reduce((reduction, frame) => applyFrame(reduction, frame), requested);

    expect(assistant(settled)).toMatchObject({
      parts: [{ type: "step_start" }, { state: "output_denied", summary: "{\"error\":\"declined\"}" }]
    });
  });

  it("files each data part after its own call, whatever the order of the round's calls", () => {
    const reduction = reduce([
      { type: "step_start" },
      {
        type: "tool_input_available",
        id: "c1",
        name: "search",
        input: {}
      },
      {
        type: "tool_input_available",
        id: "c2",
        name: "search",
        input: {}
      },
      {
        type: "data",
        tool_call_id: "c1",
        data_type: "sources",
        payload: 1
      },
      {
        type: "data",
        tool_call_id: "c1",
        data_type: "metrics",
        payload: 2
      },
      {
        type: "tool_output_available",
        id: "c1",
        name: "search",
        summary: "{}"
      },
      {
        type: "data",
        tool_call_id: "c2",
        data_type: "sources",
        payload: 3
      }
    ]);
    const message = assistant(reduction);
    const parts = message.role === "assistant" ? message.parts : [];

    expect(parts.map(part => [
      part.type,
      "tool_call_id" in part ? part.tool_call_id : undefined,
      "payload" in part ? part.payload : undefined
    ])).toEqual([
      ["step_start", undefined, undefined],
      ["tool", "c1", undefined],
      ["data", "c1", 1],
      ["data", "c1", 2],
      ["tool", "c2", undefined],
      ["data", "c2", 3]
    ]);
  });

  it("places a fold's seam before the turn's message until the turn shows output", () => {
    const history: UiMessage[] = [userMessage("earlier")];
    const before = reduce([
      {
        type: "compaction_end",
        mode: "summary",
        failed: false,
        memo: "m"
      }
    ], history);

    expect(before.messages).toEqual([
      userMessage("earlier"),
      {
        role: "compaction",
        mode: "summary",
        memo: "m"
      },
      userMessage("go")
    ]);

    const after = reduce([
      { type: "step_start" },
      {
        type: "compaction_end",
        mode: "truncate",
        failed: false
      },
      { type: "step_start" }
    ]);

    expect(after.messages).toEqual([
      userMessage("go"),
      { role: "assistant", parts: [{ type: "step_start" }] },
      { role: "compaction", mode: "truncate" },
      { role: "assistant", parts: [{ type: "step_start" }] }
    ]);
    expect(reduce([
      {
        type: "compaction_end",
        mode: "summary",
        failed: true
      }
    ]).messages).toEqual([userMessage("go")]);
  });

  it("turns abort, error, and a cut-short finish into their parts", () => {
    const reduction = reduce([
      { type: "abort", reason: "cancelled" },
      {
        type: "error",
        code: "overloaded",
        message: "busy"
      },
      { type: "finish", reason: "length" },
      { type: "finish", reason: "stop" }
    ]);

    expect(assistant(reduction)).toEqual({
      role: "assistant",
      parts: [
        { type: "notice", code: "cancelled" },
        {
          type: "error",
          code: "overloaded",
          message: "busy"
        },
        { type: "notice", code: "length" }
      ]
    });
  });
});

describe("settleInterrupted and appendNotice", () => {
  it("settle the calls still in flight and note the verdict", () => {
    const streamed = reduce([
      { type: "step_start" },
      {
        type: "tool_input_start",
        id: "c1",
        name: "save_note"
      },
      {
        type: "tool_input_available",
        id: "c2",
        name: "list_notes",
        input: {}
      },
      {
        type: "tool_output_available",
        id: "c2",
        name: "list_notes",
        summary: "{}"
      }
    ]);
    const settled = appendNotice(settleInterrupted(streamed), "outcome_unknown");

    expect(assistant(settled)).toMatchObject({
      parts: [
        { type: "step_start" },
        { tool_call_id: "c1", state: "interrupted" },
        { tool_call_id: "c2", state: "output_available" },
        { type: "notice", code: "outcome_unknown" }
      ]
    });
  });
});
