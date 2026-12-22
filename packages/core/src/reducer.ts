// The UiMessage reducer: protocol frames → exactly the messages the server derives from the
// turn's committed transcript (one shape, two sources — the recorded turn fixtures assert the
// agreement, and the Rust engine's own tests run the same rules as their parity oracle).
//
// Every function is immutable. Parts are addressed exactly — a block by its id, a tool part by
// its call id, a call's data parts after the call — never by position heuristics. The turn's
// assistant message appears with its first part; a fold's seam lands before the turn's message
// while the turn has shown nothing, after the output once it has.

import type {
  AssistantPart,
  ChatAttachment,
  CompactionMode,
  Frame,
  Interaction,
  InteractionAnswer,
  NoticeCode,
  PendingInteraction,
  SessionDetail,
  ToolPart,
  ToolState,
  UiMessage
} from "./protocol";

import { attachmentDataUrl, attachmentFromDataUrl } from "./attachments";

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
  "output_unknown",
  "not_executed"
]);

/**
 * Whether a call has ended, however it did.
 */
export function hasEnded(call: ToolPart): boolean {
  return TERMINAL_TOOL_STATES.has(call.state);
}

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

function updateCall(reduction: TurnReduction, id: string, change: (call: ToolPart) => ToolPart): TurnReduction {
  return update(reduction, id, part => part.type === "tool" ? change(part) : part);
}

// What a call keeps through every state: who it is, what it ran on, what it asked.
function identity(call: ToolPart) {
  const {
    tool_call_id: id,
    name,
    input,
    interactions
  } = call;

  return {
    type: "tool" as const,
    tool_call_id: id,
    name,
    input,
    ...interactions !== undefined && { interactions }
  };
}

// The state each frame that tells a call's end leaves it in.
const ENDS = {
  tool_output_available: "output_available",
  tool_output_error: "output_error",
  tool_output_unknown: "output_unknown",
  tool_output_denied: "output_denied",
  tool_not_executed: "not_executed"
} as const satisfies Partial<Record<Frame["type"], ToolState>>;

type EndingFrame = Extract<Frame, { type: keyof typeof ENDS }>;

function isEnding(frame: Frame): frame is EndingFrame {
  return Object.hasOwn(ENDS, frame.type);
}

// The call as the frame that ended it says: with what its view is given of it, and nothing where the
// frame gives nothing — a `null` shows the reader nothing, an absent error that nobody saw the end.
function ended(call: ToolPart, frame: EndingFrame): ToolPart {
  const {
    type,
    tool_call_id: _id,
    name: _name,
    ...given
  } = frame;

  return {
    ...identity(call),
    ...given,
    state: ENDS[type]
  } as ToolPart;
}

// The call with a card shown. An approval's input is what runs, so it is the call's from here on; a
// question leaves the call's state as it is: the answers arrive as the tool's output.
function asking(call: ToolPart, { interaction }: PendingInteraction): ToolPart {
  const interactions = [...call.interactions ?? [], interaction];

  return interaction.kind === "approval"
    ? {
        ...identity(call),
        input: interaction.input,
        interactions,
        state: "approval_requested"
      }
    : { ...call, interactions };
}

function withAnswer(card: Interaction, answer: InteractionAnswer): Interaction {
  // The server judged the answer against its card: they are of one kind.
  return { ...card, answer } as Interaction;
}

// The call with its card answered. One approved is on its way; the end of one denied follows.
function answered(call: ToolPart, cardId: string, answer: InteractionAnswer): ToolPart {
  const interactions = call.interactions?.map(card => card.id === cardId ? withAnswer(card, answer) : card);

  return {
    ...call,
    ...interactions !== undefined && { interactions },
    ...call.state === "approval_requested" && "approved" in answer && answer.approved && { state: "approval_responded" as const }
  } as ToolPart;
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
 * Apply one frame. Frames that change no message (the turn's identity, gauges, retries) leave the reduction as it is.
 */
export function applyFrame(reduction: TurnReduction, frame: Frame): TurnReduction {
  if (isEnding(frame)) {
    return updateCall(reduction, frame.tool_call_id, call => ended(call, frame));
  }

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
      return push(reduction, frame.tool_call_id, {
        type: "tool",
        tool_call_id: frame.tool_call_id,
        name: frame.name,
        input: null,
        state: "input_streaming"
      });
    }

    case "tool_input_available": {
      const part: AssistantPart = {
        type: "tool",
        tool_call_id: frame.tool_call_id,
        name: frame.name,
        input: frame.input,
        state: "input_available"
      };

      return reduction.keys.includes(frame.tool_call_id)
        ? update(reduction, frame.tool_call_id, () => part)
        : push(reduction, frame.tool_call_id, part);
    }

    case "interaction_request": {
      return updateCall(reduction, frame.tool_call_id, call => asking(call, frame));
    }

    case "interaction_resolved": {
      return updateCall(reduction, frame.tool_call_id, call => answered(call, frame.interaction_id, frame.answer));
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

// What became of a call the stream broke off on, as far as the view can tell: one the model was
// still writing never ran, nor did one whose denial was heard. Of any other nobody here knows — a
// card that still waited here may have been answered, from this view or another, before the stream
// could say so.
function brokenOff(call: ToolPart): ToolPart {
  if (hasEnded(call)) {
    return call;
  }

  const denied = call.interactions?.some(card => card.kind === "approval" && card.answer?.approved === false);

  return { ...identity(call), state: denied ? "output_denied" : call.state === "input_streaming" ? "not_executed" : "output_unknown" };
}

/**
 * The stream ended without the server's verdict: settle every tool part still in flight, so no
 * call spins forever.
 */
export function settleInterrupted(reduction: TurnReduction): TurnReduction {
  const parts = openParts(reduction);

  if (parts.every(part => part.type !== "tool" || hasEnded(part))) {
    return reduction;
  }

  return withParts(
    reduction,
    parts.map(part => part.type === "tool" ? brokenOff(part) : part),
    reduction.keys
  );
}

// What a running turn's record holds a call at before its end: as not run, while it has not run
// yet, and as of unknown outcome, while it runs (PROTOCOL.md §7.3).
const PLACEHOLDER_STATES: ReadonlySet<ToolState> = new Set(["not_executed", "output_unknown"]);

/**
 * The calls a session's record shows ended. While a turn runs, those of it — after the message
 * that started it, once that is recorded — which hold a placeholder have not.
 */
export function endedCalls(detail: SessionDetail): ToolPart[] {
  const runsFrom = detail.turn_active && detail.last_message_id === detail.turn_message_id
    ? detail.messages.findLastIndex(message => message.role === "user")
    : detail.messages.length;

  return detail.messages.flatMap((message, index) => message.role === "assistant"
    ? message.parts
        .filter(part => part.type === "tool")
        .filter(part => hasEnded(part) && !(index > runsFrom && PLACEHOLDER_STATES.has(part.state)))
    : []);
}

/**
 * What a user message was sent as: its text, and its images as attachments again; `null` where one
 * of them cannot be read back.
 */
export function sentAs(message: Extract<UiMessage, { role: "user" }>): { text: string; attachments: ChatAttachment[] } | null {
  const images = message.parts.filter(part => part.type === "image");
  const attachments = images.map(image => attachmentFromDataUrl(image.src)).filter(attachment => attachment !== null);

  return attachments.length < images.length
    ? null
    : { text: message.parts.filter(part => part.type === "text").map(part => part.text).join("\n"), attachments };
}

/**
 * The optimistic user message for a send: what the server will record of it.
 */
export function userMessage(text: string, attachments: ChatAttachment[] = []): UiMessage {
  return {
    role: "user",
    parts: [
      ...attachments.map(attachment => { return { type: "image" as const, src: attachmentDataUrl(attachment) }; }),
      ...text === "" ? [] : [{ type: "text" as const, text }]
    ]
  };
}
