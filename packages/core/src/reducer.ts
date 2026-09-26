// The UiMessage reducer: protocol frames → exactly the messages the server derives from the
// turn's committed transcript (one shape, two sources — the recorded turn fixtures assert the
// agreement, and the Rust engine's own tests run the same rules as their parity oracle).
//
// Every function is immutable. Parts are addressed exactly — a block by its id, a tool part by
// its call id, a call's data parts after the call — never by position heuristics. The turn's
// assistant message appears with its first part; a fold's seam lands before the turn's message
// while the turn has shown nothing, after the output once it has.

import type { AssistantPart, CompactionMode, Frame, NoticeCode, ToolState, UiMessage } from "./protocol";

/**
 * A streaming turn's reduction. Start one per turn with {@link startTurn}.
 */
export interface TurnReduction {
  messages: UiMessage[];
  /**
   * The index of the turn's user message in `messages`.
   */
  userIndex: number;
  /**
   * Whether the turn has shown output (a step opened).
   */
  shown: boolean;
  /**
   * Whether the trailing assistant message is the turn's own, open for parts.
   */
  open: boolean;
  /**
   * Each part's address in the open assistant message: a block id, a tool call id, the call id
   * plus `#data` for its data parts, or `""`.
   */
  keys: string[];
}

const TERMINAL_TOOL_STATES: ReadonlySet<ToolState> = new Set([
  "output_available",
  "output_error",
  "output_denied",
  "interrupted"
]);

/**
 * Begin a turn: append its user message.
 */
export function startTurn(messages: UiMessage[], user: UiMessage): TurnReduction {
  return {
    messages: [...messages, user],
    userIndex: messages.length,
    shown: false,
    open: false,
    keys: []
  };
}

// The open assistant message's parts (empty when none is open).
function openParts(reduction: TurnReduction): AssistantPart[] {
  const last = reduction.messages.at(-1);

  return reduction.open && last?.role === "assistant" ? last.parts : [];
}

function withParts(reduction: TurnReduction, parts: AssistantPart[], keys: string[]): TurnReduction {
  return {
    ...reduction,
    messages: [...reduction.messages.slice(0, -1), { role: "assistant", parts }],
    keys
  };
}

function push(reduction: TurnReduction, key: string, part: AssistantPart): TurnReduction {
  if (!reduction.open) {
    return {
      ...reduction,
      messages: [...reduction.messages, { role: "assistant", parts: [part] }],
      open: true,
      keys: [key]
    };
  }

  return withParts(reduction, [...openParts(reduction), part], [...reduction.keys, key]);
}

function update(
  reduction: TurnReduction,
  key: string,
  change: (part: AssistantPart) => AssistantPart
): TurnReduction {
  const index = reduction.keys.lastIndexOf(key);
  const parts = openParts(reduction);
  const part = parts[index];

  if (index === -1 || part === undefined) {
    return reduction;
  }

  return withParts(reduction, parts.with(index, change(part)), reduction.keys);
}

function appendDelta(reduction: TurnReduction, id: string, delta: string): TurnReduction {
  return update(reduction, id, part => part.type === "text" || part.type === "reasoning"
    ? { ...part, text: part.text + delta }
    : part);
}

function settle(reduction: TurnReduction, id: string, state: ToolState, summary: string): TurnReduction {
  return update(reduction, id, part => part.type === "tool"
    ? {
        ...part,
        state,
        summary
      }
    : part);
}

function seam(mode: CompactionMode, memo: string | undefined): UiMessage {
  return memo === undefined
    ? { role: "compaction", mode }
    : {
        role: "compaction",
        mode,
        memo
      };
}

/**
 * Apply one frame. Frames that change no message (the turn's identity, gauges, retries, the
 * card presentation) leave the reduction as it is.
 */
export function applyFrame(reduction: TurnReduction, frame: Frame): TurnReduction {
  switch (frame.type) {
    case "step_start": {
      return push({ ...reduction, shown: true }, "", { type: "step_start" });
    }

    case "text_start": {
      return push(reduction, frame.id, { type: "text", text: "" });
    }

    case "reasoning_start": {
      return push(reduction, frame.id, { type: "reasoning", text: "" });
    }

    case "text_delta": {
      return appendDelta(reduction, frame.id, frame.delta);
    }

    case "reasoning_delta": {
      return appendDelta(reduction, frame.id, frame.delta);
    }

    case "tool_input_start": {
      return push(reduction, frame.id, {
        type: "tool",
        tool_call_id: frame.id,
        name: frame.name,
        input: null,
        state: "input_streaming"
      });
    }

    case "tool_input_available": {
      const part: AssistantPart = {
        type: "tool",
        tool_call_id: frame.id,
        name: frame.name,
        input: frame.input,
        state: "input_available"
      };

      return reduction.keys.includes(frame.id)
        ? update(reduction, frame.id, () => part)
        : push(reduction, frame.id, part);
    }

    case "interaction_request": {
      // A question card leaves its tool part as it is: the answers arrive as the tool's output.
      return frame.kind === "approval"
        ? update(reduction, frame.tool_call_id, part => part.type === "tool"
            ? { ...part, state: "approval_requested" }
            : part)
        : reduction;
    }

    case "interaction_resolved": {
      return update(reduction, frame.tool_call_id, part => part.type === "tool" && part.state === "approval_requested"
        ? { ...part, state: "approval_responded" }
        : part);
    }

    case "tool_output_available": {
      return settle(reduction, frame.id, "output_available", frame.summary);
    }

    case "tool_output_error": {
      return settle(reduction, frame.id, "output_error", frame.summary);
    }

    case "tool_output_denied": {
      return settle(reduction, frame.id, "output_denied", frame.summary);
    }

    case "tool_output_interrupted": {
      return settle(reduction, frame.id, "interrupted", frame.summary);
    }

    case "data": {
      const dataKey = `${frame.tool_call_id}#data`;
      const at = reduction.keys.findLastIndex(key => key === frame.tool_call_id || key === dataKey);
      const part: AssistantPart = {
        type: "data",
        tool_call_id: frame.tool_call_id,
        data_type: frame.data_type,
        payload: frame.payload
      };

      if (at === -1) {
        return push(reduction, dataKey, part);
      }

      return withParts(
        reduction,
        openParts(reduction).toSpliced(at + 1, 0, part),
        reduction.keys.toSpliced(at + 1, 0, dataKey)
      );
    }

    case "compaction_end": {
      if (frame.failed) {
        return reduction;
      }

      const marker = seam(frame.mode, frame.memo);

      if (reduction.shown) {
        return {
          ...reduction,
          messages: [...reduction.messages, marker],
          open: false,
          keys: []
        };
      }

      // Nothing shown yet: the fold covers what preceded the turn's message.
      return {
        ...reduction,
        messages: reduction.messages.toSpliced(reduction.userIndex, 0, marker),
        userIndex: reduction.userIndex + 1
      };
    }

    case "abort": {
      return push(reduction, "", { type: "notice", code: frame.reason });
    }

    case "error": {
      return push(reduction, "", {
        type: "error",
        code: frame.code,
        message: frame.message
      });
    }

    case "finish": {
      return frame.reason === "length" || frame.reason === "content_filter" || frame.reason === "max_rounds"
        ? push(reduction, "", { type: "notice", code: frame.reason })
        : reduction;
    }

    default: {
      return reduction;
    }
  }
}

/**
 * Append a client-side notice (a reconciliation verdict) to the turn.
 */
export function appendNotice(reduction: TurnReduction, code: NoticeCode): TurnReduction {
  return push(reduction, "", { type: "notice", code });
}

/**
 * The stream ended without the server's verdict: settle every tool part still in flight as
 * `interrupted` — the verdict the server derives for a call that never got a result — so no
 * card spins forever.
 */
export function settleInterrupted(reduction: TurnReduction): TurnReduction {
  const parts = openParts(reduction);

  if (parts.every(part => part.type !== "tool" || TERMINAL_TOOL_STATES.has(part.state))) {
    return reduction;
  }

  return withParts(
    reduction,
    parts.map(part => part.type === "tool" && !TERMINAL_TOOL_STATES.has(part.state)
      ? { ...part, state: "interrupted" }
      : part),
    reduction.keys
  );
}

/**
 * The optimistic user message for a send.
 */
export function userMessage(text: string, images: string[] = []): UiMessage {
  return {
    role: "user",
    parts: [
      ...images.map(src => { return { type: "image" as const, src }; }),
      ...text === "" ? [] : [{ type: "text" as const, text }]
    ]
  };
}
