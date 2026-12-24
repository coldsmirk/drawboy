import type { AssistantPart, ToolPart } from "@coldsmirk/drawboy-core";

import type { CallStanding } from "./calls.testing";
import type { TranscriptFaces } from "./transcript-blocks";

import { describe, expect, it } from "vitest";

import { approvalOf, DONE, questionsOf, toolCall } from "./calls.testing";
import { transcriptBlocks, worksUnseen } from "./transcript-blocks";

const RUNNING: CallStanding = { state: "input_available" };

function call(id: string, standing: CallStanding = DONE, interactions?: ToolPart["interactions"]): ToolPart {
  return toolCall(id, "find_notes", standing, interactions && { interactions });
}

const round: AssistantPart = { type: "step_start" };

function reasoning(text: string): AssistantPart {
  return { type: "reasoning", text };
}

function text(words: string): AssistantPart {
  return { type: "text", text: words };
}

const NO_FACES: TranscriptFaces = {
  tools: {},
  defaultTool: {},
  dataRenderers: {},
  showReasoning: true
};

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
function shape(parts: AssistantPart[], faces: TranscriptFaces = NO_FACES): string[] {
  return transcriptBlocks(parts, faces).map(block => {
    if (block.kind === "part") {
      return name(block.part);
    }

    const steps = block.steps.map(step => name(step.part));

    return `[${steps.join(" ")}]`;
  });
}

describe("transcriptBlocks", () => {
  it("makes one block of a run of calls that ask nothing, across rounds and the reasoning between them", () => {
    const parts = [round, reasoning("first"), call("a"), round, reasoning("then"), call("b"), call("c"), round, text("Done.")];

    expect(shape(parts)).toEqual(["[reasoning a reasoning b c]", "text"]);
  });

  it("leaves reasoning with no call beside it to itself", () => {
    expect(shape([round, reasoning("hm"), text("Yes.")])).toEqual(["reasoning", "text"]);
  });

  it("stands a call that asked the user, and one a host draws, in places of their own", () => {
    const parts = [call("a"), call("b", DONE, [approvalOf({}, { approved: true })]), call("c"), call("d", DONE, [questionsOf([])]), toolCall("e", "chart")];
    const faces = { ...NO_FACES, tools: { chart: { render: () => null } } };

    expect(shape(parts, faces)).toEqual(["[a]", "b", "[c]", "d", "e"]);
  });

  it("ends a run at data somebody draws, and at nothing nobody sees", () => {
    const parts = [call("a"), data("a", "unknown"), round, text(" \n"), call("b"), data("b", "sources"), call("c"), data("c", "records")];

    expect(shape(parts, { ...NO_FACES, dataRenderers: { records: () => null } })).toEqual(["[a b]", "data", "[c]", "data"]);
  });

  it("shows no call waiting its turn behind another", () => {
    const parts = [
      call("a", { state: "approval_requested" }, [approvalOf({})]),
      call("b", RUNNING),
      call("c", RUNNING)
    ];

    expect(shape(parts)).toEqual(["a"]);
    expect(shape([call("a"), ...parts.slice(1)])).toEqual(["[a b]"]);
  });

  it("keeps a run's key while it grows", () => {
    const [before] = transcriptBlocks([round, call("a")], NO_FACES);
    const [after] = transcriptBlocks([round, call("a"), round, call("b")], NO_FACES);

    expect(after?.key).toBe(before?.key);
  });

  it("draws a call by itself, or nothing of it but its data, as the host has it", () => {
    const parts = [call("a"), toolCall("b", "build"), call("c"), toolCall("d", "ping"), data("d", "sources"), call("e")];
    const faces: TranscriptFaces = { ...NO_FACES, tools: { build: { display: "standalone" }, ping: { display: "hidden" } } };

    expect(shape(parts, faces)).toEqual(["[a]", "b", "[c]", "data", "[e]"]);
    expect(shape([call("a"), toolCall("d", "ping"), call("e")], faces)).toEqual(["[a e]"]);
  });

  it("lets the call decide, and folds it with the rest where the host's word throws", () => {
    const failed: CallStanding = { state: "output_error", error: {} };
    const faces: TranscriptFaces = {
      ...NO_FACES,
      tools: {
        find_notes: { display: each => each.state === "output_available" ? "hidden" : "standalone" },
        broken: {
          display: () => {
            throw new Error("host bug");
          }
        }
      }
    };

    expect(shape([call("a"), call("b", failed), toolCall("c", "broken")], faces)).toEqual(["b", "[c]"]);
  });

  it("never hides a call that asked the user, before its answer or after it", () => {
    const hidden: TranscriptFaces = { ...NO_FACES, defaultTool: { display: "hidden" } };

    const asked = call("b", { state: "approval_requested" }, [approvalOf({})]);
    const answered = call("b", DONE, [approvalOf({}, { approved: true })]);

    expect(shape([call("a"), asked], hidden)).toEqual(["b"]);
    expect(shape([call("a"), answered], hidden)).toEqual(["b"]);
  });

  it("sees a tool that draws itself though the default hides the rest, unless its own face hides it", () => {
    const faces: TranscriptFaces = {
      ...NO_FACES,
      defaultTool: { display: "hidden" },
      tools: { chart: { render: () => null }, secret: { render: () => null, display: "hidden" } }
    };

    expect(shape([call("a"), toolCall("b", "chart"), toolCall("c", "secret")], faces)).toEqual(["b"]);
  });

  it("draws every call by the default's own drawing, where a face has none", () => {
    expect(shape([call("a"), call("b")], { ...NO_FACES, defaultTool: { render: () => null } })).toEqual(["a", "b"]);
  });

  it("leaves reasoning out where the host does", () => {
    expect(shape([reasoning("hm"), call("a"), reasoning("so"), text("Yes.")], { ...NO_FACES, showReasoning: false })).toEqual(["[a]", "text"]);
  });
});

describe("worksUnseen", () => {
  const hidden: TranscriptFaces = {
    ...NO_FACES,
    defaultTool: { display: "hidden" },
    showReasoning: false
  };

  it.each([
    {
      at: "nothing yet",
      parts: [round],
      unseen: true
    },
    {
      at: "its words",
      parts: [round, text("So")],
      unseen: false
    },
    {
      at: "the line a fence opens on",
      parts: [round, text("\n```sql")],
      unseen: true
    },
    {
      at: "a fence",
      parts: [round, text("```sql\n")],
      unseen: false
    },
    {
      at: "a fence that opens after its words",
      parts: [round, text("So:\n\n```sq")],
      unseen: false
    },
    {
      at: "a round after its words",
      parts: [round, text("So"), round],
      unseen: true
    },
    {
      at: "a call folded into its line",
      parts: [call("a", RUNNING)],
      unseen: false
    },
    {
      at: "a call it hides",
      parts: [text("So"), call("a", RUNNING)],
      faces: hidden,
      unseen: true
    },
    {
      at: "a reasoning it hides",
      parts: [text("So"), reasoning("hm")],
      faces: hidden,
      unseen: true
    },
    {
      at: "a card",
      parts: [call("a", { state: "approval_requested" }, [approvalOf({})])],
      faces: hidden,
      unseen: false
    },
    {
      at: "what comes after a card",
      parts: [call("a", DONE, [approvalOf({}, { approved: true })])],
      unseen: true
    }
  ])("is $unseen of a reply at $at", ({
    parts,
    faces = NO_FACES,
    unseen
  }) => {
    expect(worksUnseen(parts, faces)).toBe(unseen);
  });
});
