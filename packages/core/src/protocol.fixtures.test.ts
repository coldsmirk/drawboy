// The golden-fixture gate: the Rust side writes protocol/fixtures/*.json (see
// crates/drawboy/tests/protocol_fixtures.rs); this suite parses the same files and asserts the
// reducer produces the identical UiMessage — drift protection across the two implementations
// without codegen.

import type { Frame, UiMessage } from "./protocol";

import { describe, expect, it } from "vitest";

// The Rust suite writes these; resolveJsonModule imports them straight into the tests.
import framesFixture from "../../../protocol/fixtures/frames.json";
import turnFixture from "../../../protocol/fixtures/turn.json";
import { parseFrame } from "./protocol";
import { applyFrame, finalizeTurn, startTurn, userMessage } from "./reducer";

describe("protocol fixtures", () => {
  it("parses every pinned frame kind", () => {
    const frames = framesFixture as unknown[];

    expect(frames.length).toBeGreaterThanOrEqual(20);

    const kinds = new Set<string>();

    for (const raw of frames) {
      const frame = parseFrame(JSON.stringify(raw));

      expect(frame, `frame must parse: ${JSON.stringify(raw)}`).not.toBeNull();
      kinds.add((frame as Frame).type);
    }

    // Every kind the TypeScript union names is pinned by the Rust side.
    for (const kind of [
      "turn_start",
      "step_start",
      "step_end",
      "text_start",
      "text_delta",
      "text_end",
      "reasoning_start",
      "reasoning_delta",
      "reasoning_end",
      "tool_input_available",
      "tool_output_available",
      "tool_output_error",
      "tool_output_denied",
      "interaction_request",
      "interaction_resolved",
      "usage",
      "compaction_start",
      "compaction_end",
      "data",
      "error",
      "abort",
      "finish"
    ]) {
      expect(kinds, `fixture must pin '${kind}'`).toContain(kind);
    }
  });

  it("reduces the full-turn stream to the server-derived UiMessages", () => {
    const turn = turnFixture as unknown as {
      frames: Frame[];
      user_text: string;
      ui_messages: UiMessage[];
    };

    let reduction = startTurn([], userMessage(turn.user_text));

    for (const frame of turn.frames) {
      reduction = applyFrame(reduction, frame);
    }

    const reduced = finalizeTurn(reduction.messages);

    // One shape, two sources: the live reduction equals the stored-transcript derivation,
    // byte for byte.
    expect(reduced).toEqual(turn.ui_messages);
  });
});
