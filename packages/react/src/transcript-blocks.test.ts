import type { AssistantPart } from "@coldsmirk/drawboy-core";

import type { BlockFaces, ToolPart } from "./transcript-blocks";

import { describe, expect, it } from "vitest";

import { blocksOf } from "./transcript-blocks";

function call(id: string, more: Partial<ToolPart> = {}): ToolPart {
  return {
    type: "tool",
    tool_call_id: id,
    name: "find_notes",
    input: {},
    state: "output_available",
    ...more
  };
}

const round: AssistantPart = { type: "step_start" };

function reasoning(text: string): AssistantPart {
  return { type: "reasoning", text };
}

function text(words: string): AssistantPart {
  return { type: "text", text: words };
}

const NO_FACES: BlockFaces = { tools: {}, dataRenderers: {} };

function data(id: string, type: string): AssistantPart {
  return {
    type: "data",
    tool_call_id: id,
    data_type: type,
    payload: []
  };
}

function name(part: AssistantPart): string {
  return part.type === "tool" ? part.tool_call_id : part.type;
}

// The blocks of `parts` by what each holds: a run's steps in brackets.
function shape(parts: AssistantPart[], faces: BlockFaces = NO_FACES): string[] {
  return blocksOf(parts, faces).map(block => {
    if (block.kind === "part") {
      return name(block.part);
    }

    const steps = block.steps.map(step => name(step.part));

    return `[${steps.join(" ")}]`;
  });
}

describe("blocksOf", () => {
  it("makes one block of a run of calls that ask nothing, across rounds and the reasoning between them", () => {
    const parts = [round, reasoning("first"), call("a"), round, reasoning("then"), call("b"), call("c"), round, text("Done.")];

    expect(shape(parts)).toEqual(["[reasoning a reasoning b c]", "text"]);
  });

  it("leaves reasoning with no call beside it to itself", () => {
    expect(shape([round, reasoning("hm"), text("Yes.")])).toEqual(["reasoning", "text"]);
  });

  it("stands a call that asked the user, and one a host draws, in places of their own", () => {
    const parts = [call("a"), call("b", { asked: "approval" }), call("c"), call("d", { asked: "question" }), call("e", { name: "chart" })];
    const faces = { ...NO_FACES, tools: { chart: { render: () => null } } };

    expect(shape(parts, faces)).toEqual(["[a]", "b", "[c]", "d", "e"]);
  });

  it("ends a run at data somebody draws, and at nothing nobody sees", () => {
    const parts = [call("a"), data("a", "unknown"), round, text(" \n"), call("b"), data("b", "sources"), call("c"), data("c", "records")];

    expect(shape(parts, { ...NO_FACES, dataRenderers: { records: () => null } })).toEqual(["[a b]", "data", "[c]", "data"]);
  });

  it("shows no call waiting its turn behind another", () => {
    const parts = [
      call("a", { state: "approval_requested", asked: "approval" }),
      call("b", { state: "input_available" }),
      call("c", { state: "input_available" })
    ];

    expect(shape(parts)).toEqual(["a"]);
    expect(shape([call("a"), ...parts.slice(1)])).toEqual(["[a b]"]);
  });

  it("keeps a run's key while it grows", () => {
    const [before] = blocksOf([round, call("a")], NO_FACES);
    const [after] = blocksOf([round, call("a"), round, call("b")], NO_FACES);

    expect(after?.key).toBe(before?.key);
  });
});
