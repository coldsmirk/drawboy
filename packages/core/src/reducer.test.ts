import type { AssistantPart, Frame, SessionDetail, ToolState, UiMessage } from "./protocol";
import type { TurnReduction } from "./reducer";

import { describe, expect, it } from "vitest";

import { appendNotice, applyFrame, endedCalls, settleInterrupted, startTurn, userMessage } from "./reducer";

function reduce(frames: Frame[], history: UiMessage[] = []): TurnReduction {
  return frames.reduce((reduction, frame) => applyFrame(reduction, frame), startTurn(history, userMessage("go")));
}

function assistant(reduction: TurnReduction): UiMessage {
  const last = reduction.messages.at(-1);

  expect(last?.role).toBe("assistant");

  return last as UiMessage;
}

// A call that showed the user a card of `kind`, answered.
function asked(kind: "approval" | "question", id: string): Frame[] {
  return [
    {
      type: "tool_input_available",
      id,
      name: "save_note",
      input: {}
    },
    {
      type: "interaction_request",
      id: `i-${id}`,
      tool_call_id: id,
      kind,
      name: "save_note",
      payload: {}
    },
    {
      type: "interaction_resolved",
      id: `i-${id}`,
      tool_call_id: id
    }
  ];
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

  it("keeps what a call asked, whatever came of it, and what the user said in declining", () => {
    const settled = reduce([
      { type: "step_start" },
      ...asked("approval", "c1"),
      {
        type: "tool_output_denied",
        id: "c1",
        name: "save_note",
        summary: "{}",
        words: "三天"
      },
      ...asked("question", "c2"),
      {
        type: "tool_output_unknown",
        id: "c2",
        name: "save_note",
        summary: "{}"
      }
    ]);

    expect(assistant(settled)).toMatchObject({
      parts: [
        { type: "step_start" },
        {
          state: "output_denied",
          asked: "approval",
          words: "三天"
        },
        { state: "output_unknown", asked: "question" }
      ]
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
  it("never say of a card that waited that its call did not run", () => {
    const streamed = reduce([
      { type: "step_start" },
      {
        type: "tool_input_available",
        id: "c1",
        name: "save_note",
        input: {}
      },
      {
        type: "interaction_request",
        id: "i1",
        tool_call_id: "c1",
        kind: "approval",
        name: "save_note",
        payload: {}
      }
    ]);

    expect(assistant(settleInterrupted(streamed))).toMatchObject({ parts: [{ type: "step_start" }, { tool_call_id: "c1", state: "output_unknown" }] });
  });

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
      },
      {
        type: "tool_input_available",
        id: "c3",
        name: "sync",
        input: {}
      }
    ]);
    const settled = appendNotice(settleInterrupted(streamed), "outcome_unknown");

    expect(assistant(settled)).toMatchObject({
      parts: [
        { type: "step_start" },
        { tool_call_id: "c1", state: "interrupted" },
        { tool_call_id: "c2", state: "output_available" },
        // It may have been running as the stream broke: nobody here knows.
        { tool_call_id: "c3", state: "output_unknown" },
        { type: "notice", code: "outcome_unknown" }
      ]
    });
  });
});

function recordedCall(id: string, state: ToolState): AssistantPart {
  return {
    type: "tool",
    tool_call_id: id,
    name: "save_note",
    input: {},
    state
  };
}

describe("endedCalls", () => {
  const earlier: AssistantPart[] = [recordedCall("c1", "output_unknown")];
  const last: AssistantPart[] = [
    recordedCall("c2", "output_available"),
    recordedCall("c3", "output_unknown"),
    recordedCall("c4", "interrupted")
  ];
  const messages: UiMessage[] = [
    userMessage("earlier"),
    { role: "assistant", parts: earlier },
    userMessage("now"),
    { role: "assistant", parts: last }
  ];

  it.each([
    {
      name: "every ended call once no turn runs",
      turn: null,
      last: "m2",
      ids: ["c1", "c2", "c3", "c4"]
    },
    {
      name: "not the placeholders of the turn that runs",
      turn: "m2",
      last: "m2",
      ids: ["c1", "c2"]
    },
    {
      name: "those of earlier turns while the running one's message is not recorded",
      turn: "m3",
      last: "m2",
      ids: ["c1", "c2", "c3", "c4"]
    }
  ])("reads $name", ({
    turn,
    last: recorded,
    ids
  }) => {
    const detail = {
      messages,
      turn_active: turn !== null,
      turn_message_id: turn,
      last_message_id: recorded
    } as SessionDetail;

    expect(endedCalls(detail).map(part => part.tool_call_id)).toEqual(ids);
  });
});
