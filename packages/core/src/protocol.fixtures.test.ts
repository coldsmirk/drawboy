// The golden-fixture gate: the Rust side records protocol/fixtures (every frame kind, and real
// turns over HTTP — see crates/drawboy/tests/protocol_fixtures.rs); this suite replays the same
// files: every recorded turn's frames must reduce to exactly the messages the server derived
// from the committed transcript.

import type { Frame, UiMessage } from "./protocol";

import { describe, expect, it } from "vitest";

import framesFixture from "../../../protocol/fixtures/frames.json";
import auditUnavailable from "../../../protocol/fixtures/turns/audit_unavailable.json";
import compaction from "../../../protocol/fixtures/turns/compaction.json";
import denied from "../../../protocol/fixtures/turns/denied.json";
import deniedWithReason from "../../../protocol/fixtures/turns/denied_with_reason.json";
import preparedInput from "../../../protocol/fixtures/turns/prepared_input.json";
import providerError from "../../../protocol/fixtures/turns/provider_error.json";
import questions from "../../../protocol/fixtures/turns/questions.json";
import toolEnds from "../../../protocol/fixtures/turns/tool_ends.json";
import toolRounds from "../../../protocol/fixtures/turns/tool_rounds.json";
import truncated from "../../../protocol/fixtures/turns/truncated.json";
import { parseFrame } from "./protocol";
import { applyFrame, startTurn } from "./reducer";

interface RecordedTurn {
  frames: Frame[];
  messages: UiMessage[];
}

const TURNS: Record<string, unknown> = {
  audit_unavailable: auditUnavailable,
  compaction,
  denied,
  denied_with_reason: deniedWithReason,
  prepared_input: preparedInput,
  provider_error: providerError,
  questions,
  tool_ends: toolEnds,
  tool_rounds: toolRounds,
  truncated
};

const FRAME_KINDS: Array<Frame["type"]> = [
  "turn_start",
  "step_start",
  "step_end",
  "text_start",
  "text_delta",
  "text_end",
  "reasoning_start",
  "reasoning_delta",
  "reasoning_end",
  "tool_input_start",
  "tool_input_delta",
  "tool_input_available",
  "tool_output_available",
  "tool_output_error",
  "tool_output_denied",
  "tool_output_unknown",
  "tool_not_executed",
  "interaction_request",
  "interaction_resolved",
  "data",
  "usage",
  "compaction_start",
  "compaction_end",
  "retry",
  "error",
  "abort",
  "finish"
];

describe("protocol fixtures", () => {
  it("pins and parses every frame kind", () => {
    const kinds = new Set<string>();

    for (const raw of framesFixture as unknown[]) {
      const frame = parseFrame(JSON.stringify(raw));

      expect(frame, `frame must parse: ${JSON.stringify(raw)}`).not.toBeNull();
      kinds.add(frame?.type ?? "");
    }

    expect([...kinds].toSorted()).toEqual(FRAME_KINDS.toSorted());
  });

  it("skips a frame this client does not know, or one missing a field it needs", () => {
    expect(parseFrame(JSON.stringify({ type: "hologram", id: "h1" }))).toBeNull();

    // Kinds named like inherited properties are unknown kinds too, not a crash.
    for (const type of ["constructor", "toString", "__proto__", "hasOwnProperty"]) {
      expect(parseFrame(`{"type":${JSON.stringify(type)}}`)).toBeNull();
    }

    expect(parseFrame(JSON.stringify({ type: "text_delta", id: "t1" }))).toBeNull();
    expect(parseFrame("not json")).toBeNull();
    expect(parseFrame(JSON.stringify({
      type: "text_delta",
      id: "t1",
      delta: ""
    }))).not.toBeNull();
  });

  it.each(Object.entries(TURNS))("reduces the recorded %s turn to the server's messages", (_name, fixture) => {
    const turn = fixture as RecordedTurn;
    const user = turn.messages.find(message => message.role === "user");

    expect(user).toBeDefined();

    let reduction = startTurn([], user as UiMessage);

    for (const frame of turn.frames) {
      const parsed = parseFrame(JSON.stringify(frame));

      expect(parsed).not.toBeNull();
      reduction = applyFrame(reduction, parsed as Frame);
    }

    // One shape, two sources: the live reduction equals the stored-transcript derivation.
    expect(reduction.messages).toStrictEqual(turn.messages);
  });
});
