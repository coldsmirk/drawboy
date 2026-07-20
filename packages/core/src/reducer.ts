// The UiMessage reducer: protocol frames → the same message shape the server derives from a
// stored transcript (one shape, two sources — the golden fixtures assert the agreement).
//
// Every reducer is immutable. Content is addressed exactly: text/reasoning deltas by block id
// (never tail-append heuristics), tool outcomes by tool call id, interaction transitions by
// tool call id with the protocol's oldest-non-terminal-by-name fallback. All content mutations
// target the trailing assistant message — the client appends one when a turn starts.

import type { AssistantPart, Frame, ToolState, UiMessage } from "./protocol";

/**
 * The streaming-turn state the reducer threads: the conversation plus the open-block index
 * (block id → part index within the trailing assistant message). Create one per turn with
 * {@link startTurn}; blocks never span turns.
 */
export interface TurnReduction {
  messages: UiMessage[];
  blocks: Record<string, number>;
}

/**
 * Begin a streaming turn: append the optimistic user message (when the caller has one to show)
 * and the empty assistant message the frames will fill.
 */
export function startTurn(messages: UiMessage[], user: UiMessage | null): TurnReduction {
  const opened = user === null ? [...messages] : [...messages, user];

  opened.push({ role: "assistant", parts: [] });

  return { messages: opened, blocks: {} };
}

// Apply `mutate` to the trailing assistant message's parts. No-op when the conversation does
// not end in an assistant message — frames arriving after a reset must not corrupt state.
function updateTail(
  reduction: TurnReduction,
  mutate: (parts: AssistantPart[]) => AssistantPart[]
): TurnReduction {
  const last = reduction.messages.at(-1);

  if (!last || last.role !== "assistant") {
    return reduction;
  }

  return {
    ...reduction,
    messages: [
      ...reduction.messages.slice(0, -1),
      { role: "assistant", parts: mutate(last.parts) }
    ]
  };
}

function openBlock(
  reduction: TurnReduction,
  id: string,
  part: AssistantPart
): TurnReduction {
  const last = reduction.messages.at(-1);

  if (!last || last.role !== "assistant") {
    return reduction;
  }

  const next = updateTail(reduction, parts => [...parts, part]);

  return { ...next, blocks: { ...next.blocks, [id]: last.parts.length } };
}

function appendToBlock(reduction: TurnReduction, id: string, delta: string): TurnReduction {
  const index = reduction.blocks[id];

  if (index === undefined) {
    return reduction;
  }

  return updateTail(reduction, parts => parts.map((part, at) => {
    if (at !== index || (part.type !== "text" && part.type !== "reasoning")) {
      return part;
    }

    return { ...part, text: part.text + delta };
  }));
}

const TERMINAL_TOOL_STATES: ReadonlySet<ToolState> = new Set([
  "output_available",
  "output_error",
  "output_denied",
  "interrupted"
]);

/**
 * The tool part an interaction frame targets: by exact call id when the frame carries one, else
 * the OLDEST non-terminal part with the frame's tool name (tools execute sequentially in
 * announcement order, so the oldest pending call is the executing one — PROTOCOL.md §3.4).
 */
function interactionTargetIndex(
  parts: AssistantPart[],
  toolCallId: string | null,
  name: string
): number {
  return parts.findIndex(part => part.type === "tool"
    && (toolCallId === null ? part.name === name : part.tool_call_id === toolCallId)
    && !TERMINAL_TOOL_STATES.has(part.state));
}

function settleTool(
  reduction: TurnReduction,
  id: string,
  state: ToolState,
  summary: string
): TurnReduction {
  return updateTail(reduction, parts => parts.map(part => part.type === "tool" && part.tool_call_id === id
    ? {
        ...part,
        state,
        summary
      }
    : part));
}

/**
 * Apply one frame. Lifecycle frames the client owns (`turn_start`, `usage`, compaction,
 * interaction card presentation, `finish`) pass through unchanged — this reducer produces
 * message content only.
 */
export function applyFrame(reduction: TurnReduction, frame: Frame): TurnReduction {
  switch (frame.type) {
    case "step_start": {
      return updateTail(reduction, parts => [...parts, { type: "step_start" }]);
    }

    case "text_start": {
      return openBlock(reduction, frame.id, { type: "text", text: "" });
    }

    case "reasoning_start": {
      return openBlock(reduction, frame.id, { type: "reasoning", text: "" });
    }

    case "text_delta": {
      return appendToBlock(reduction, frame.id, frame.delta);
    }

    case "reasoning_delta": {
      return appendToBlock(reduction, frame.id, frame.delta);
    }

    case "tool_input_available": {
      return updateTail(reduction, parts => [
        ...parts,
        {
          type: "tool",
          tool_call_id: frame.id,
          name: frame.name,
          input: frame.input,
          state: "input_available"
        }
      ]);
    }

    case "interaction_request": {
      if (frame.kind !== "approval") {
        // A question card does not change its tool part's state (the ask_question call stays
        // input_available; its answers arrive as the tool output).
        return reduction;
      }

      return updateTail(reduction, parts => {
        const index = interactionTargetIndex(parts, frame.tool_call_id, frame.name);

        return index === -1
          ? parts
          : parts.map((part, at) => at === index && part.type === "tool"
              ? { ...part, state: "approval_requested" }
              : part);
      });
    }

    case "interaction_resolved": {
      return updateTail(reduction, parts => parts.map(part => part.type === "tool"
        && part.state === "approval_requested"
        && (frame.tool_call_id === null || part.tool_call_id === frame.tool_call_id)
        ? { ...part, state: "approval_responded" }
        : part));
    }

    case "tool_output_available": {
      return settleTool(reduction, frame.id, "output_available", frame.summary);
    }

    case "tool_output_error": {
      return settleTool(reduction, frame.id, "output_error", frame.summary);
    }

    case "tool_output_denied": {
      return settleTool(reduction, frame.id, "output_denied", frame.summary);
    }

    case "data": {
      return updateTail(reduction, parts => [
        ...parts,
        {
          type: "data",
          data_type: frame.data_type,
          payload: frame.payload
        }
      ]);
    }

    case "error": {
      return updateTail(reduction, parts => [...parts, { type: "error", message: frame.message }]);
    }

    case "abort": {
      return updateTail(reduction, parts => [...parts, { type: "notice", code: frame.reason }]);
    }

    default: {
      return reduction;
    }
  }
}

/**
 * The turn is over (finish, failure, or cancellation): mark any tool part still non-terminal as
 * `interrupted` so no card is stuck spinning forever — the same verdict the server derives for
 * a stored call without a result.
 */
export function finalizeTurn(messages: UiMessage[]): UiMessage[] {
  const last = messages.at(-1);

  if (!last || last.role !== "assistant") {
    return messages;
  }

  const parts = last.parts.map(part => part.type === "tool" && !TERMINAL_TOOL_STATES.has(part.state)
    ? { ...part, state: "interrupted" as const }
    : part);

  return [...messages.slice(0, -1), { role: "assistant", parts }];
}

/**
 * A compaction settled: insert the seam — before the trailing assistant message while it is
 * still empty (pre-send compaction runs before any content streams), after it otherwise
 * (end-of-turn compaction). The seam's text is empty live; the memo is server state and shows
 * on reload.
 */
export function insertCompactionSeam(messages: UiMessage[]): UiMessage[] {
  const seam: UiMessage = { role: "compaction", parts: [{ type: "text", text: "" }] };
  const last = messages.at(-1);

  if (last?.role === "assistant" && last.parts.length === 0) {
    return [...messages.slice(0, -1), seam, last];
  }

  return [...messages, seam];
}

/**
 * Build the optimistic user message for a send.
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

/**
 * Append a client-side notice/error part to the trailing assistant message.
 */
export function appendClientPart(messages: UiMessage[], part: AssistantPart): UiMessage[] {
  const last = messages.at(-1);

  if (!last || last.role !== "assistant") {
    return messages;
  }

  return [...messages.slice(0, -1), { role: "assistant", parts: [...last.parts, part] }];
}
