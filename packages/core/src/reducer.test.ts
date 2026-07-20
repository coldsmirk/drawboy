import type { Frame, UiMessage } from "./protocol";

import { describe, expect, it } from "vitest";

import {
  applyFrame,
  finalizeTurn,
  insertCompactionSeam,
  startTurn,
  userMessage
} from "./reducer";

function reduce(frames: Frame[], user = userMessage("问题")): UiMessage[] {
  let reduction = startTurn([], user);

  for (const frame of frames) {
    reduction = applyFrame(reduction, frame);
  }

  return reduction.messages;
}

describe("block-scoped streaming", () => {
  it("appends deltas by block id, never by tail position", () => {
    const messages = reduce([
      { type: "step_start" },
      { type: "reasoning_start", id: "b1" },
      {
        type: "reasoning_delta",
        id: "b1",
        delta: "想一"
      },
      {
        type: "reasoning_delta",
        id: "b1",
        delta: "想"
      },
      { type: "reasoning_end", id: "b1" },
      { type: "text_start", id: "b2" },
      {
        type: "text_delta",
        id: "b2",
        delta: "你好"
      },
      // A late delta for the CLOSED reasoning block still lands in ITS part.
      {
        type: "reasoning_delta",
        id: "b1",
        delta: "。"
      },
      {
        type: "text_delta",
        id: "b2",
        delta: "！"
      }
    ]);

    expect(messages[1]).toEqual({
      role: "assistant",
      parts: [
        { type: "step_start" },
        { type: "reasoning", text: "想一想。" },
        { type: "text", text: "你好！" }
      ]
    });
  });

  it("drops deltas for unknown blocks instead of corrupting the tail", () => {
    const messages = reduce([
      { type: "step_start" },
      { type: "text_start", id: "b1" },
      {
        type: "text_delta",
        id: "b9",
        delta: "孤儿"
      }
    ]);

    expect(messages[1]).toEqual({
      role: "assistant",
      parts: [{ type: "step_start" }, { type: "text", text: "" }]
    });
  });
});

describe("the tool state machine", () => {
  const call: Frame = {
    type: "tool_input_available",
    id: "call_1",
    name: "save_note",
    input: { title: "hi" }
  };

  it("walks input → approval_requested → approval_responded → output", () => {
    let reduction = startTurn([], userMessage("保存"));

    reduction = applyFrame(reduction, { type: "step_start" });
    reduction = applyFrame(reduction, call);

    const at = (state: string) => {
      const last = reduction.messages.at(-1);

      if (last?.role !== "assistant") {
        throw new Error("expected assistant tail");
      }

      const tool = last.parts.find(part => part.type === "tool");

      expect(tool && "state" in tool ? tool.state : null).toBe(state);
    };

    at("input_available");
    reduction = applyFrame(reduction, {
      type: "interaction_request",
      id: "i1",
      tool_call_id: "call_1",
      kind: "approval",
      name: "save_note",
      payload: {}
    });
    at("approval_requested");
    reduction = applyFrame(reduction, {
      type: "interaction_resolved",
      id: "i1",
      tool_call_id: "call_1"
    });
    at("approval_responded");
    reduction = applyFrame(reduction, {
      type: "tool_output_available",
      id: "call_1",
      name: "save_note",
      summary: "{\"ok\":true}"
    });
    at("output_available");
  });

  it("binds a card without a call id to the OLDEST non-terminal call of that name", () => {
    let reduction = startTurn([], userMessage("保存两条"));

    reduction = applyFrame(reduction, { type: "step_start" });
    reduction = applyFrame(reduction, call);
    reduction = applyFrame(reduction, { ...call, id: "call_2" });
    reduction = applyFrame(reduction, {
      type: "interaction_request",
      id: "i1",
      tool_call_id: null,
      kind: "approval",
      name: "save_note",
      payload: {}
    });

    const last = reduction.messages.at(-1);

    if (last?.role !== "assistant") {
      throw new Error("expected assistant tail");
    }

    const states = last.parts
      .filter(part => part.type === "tool")
      .map(part => "state" in part ? part.state : null);

    expect(states).toEqual(["approval_requested", "input_available"]);
  });

  it("classifies denial distinctly and finalizes stragglers as interrupted", () => {
    let reduction = startTurn([], userMessage("保存"));

    reduction = applyFrame(reduction, { type: "step_start" });
    reduction = applyFrame(reduction, call);
    reduction = applyFrame(reduction, {
      type: "tool_output_denied",
      id: "call_1",
      name: "save_note",
      summary: "{\"error\":\"declined\",\"denied\":true}"
    });
    reduction = applyFrame(reduction, { ...call, id: "call_2" });

    const finalized = finalizeTurn(reduction.messages);
    const last = finalized.at(-1);

    if (last?.role !== "assistant") {
      throw new Error("expected assistant tail");
    }

    const states = last.parts
      .filter(part => part.type === "tool")
      .map(part => "state" in part ? part.state : null);

    expect(states).toEqual(["output_denied", "interrupted"]);
  });
});

describe("client-only parts", () => {
  it("appends data, error, and abort parts to the live tail", () => {
    const messages = reduce([
      { type: "step_start" },
      {
        type: "data",
        data_type: "sources",
        payload: [{ title: "t", url: "u" }]
      },
      { type: "error", message: "boom" },
      { type: "abort", reason: "tool_timeout" }
    ]);
    const last = messages.at(-1);

    if (last?.role !== "assistant") {
      throw new Error("expected assistant tail");
    }

    expect(last.parts).toEqual([
      { type: "step_start" },
      {
        type: "data",
        data_type: "sources",
        payload: [{ title: "t", url: "u" }]
      },
      { type: "error", message: "boom" },
      { type: "notice", code: "tool_timeout" }
    ]);
  });
});

describe("compaction seams", () => {
  it("inserts before a still-empty streaming reply, after otherwise", () => {
    const empty = startTurn([], userMessage("hi")).messages;
    const before = insertCompactionSeam(empty);

    expect(before.at(-2)).toEqual({
      role: "compaction",
      parts: [{ type: "text", text: "" }]
    });
    expect(before.at(-1)).toEqual({ role: "assistant", parts: [] });

    const streamed = reduce([
      { type: "step_start" },
      { type: "text_start", id: "b1" },
      {
        type: "text_delta",
        id: "b1",
        delta: "回答"
      }
    ]);
    const after = insertCompactionSeam(streamed);

    expect(after.at(-1)).toEqual({
      role: "compaction",
      parts: [{ type: "text", text: "" }]
    });
  });
});
