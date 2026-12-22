// A server for the client's tests: recorded payloads and streams a test speaks on, served through a
// fake transport — a renamed or reshaped field on the server side fails here.

import type { AssistantClientAdapters, AssistantClientOptions, AssistantError } from "../client";
import type {
  AssistantPart,
  AssistantStatus,
  ChatRequest,
  Frame,
  Interaction,
  InteractionAnswer,
  SessionDetail,
  ToolPart,
  ToolState,
  UiMessage
} from "../protocol";
import type { TransportInit } from "../transport";

import { expect } from "vitest";

import errorFixture from "../../../../protocol/fixtures/rest/error.json";
import sessionFixture from "../../../../protocol/fixtures/rest/session.json";
import statusFixture from "../../../../protocol/fixtures/rest/status.json";
import toolRounds from "../../../../protocol/fixtures/turns/tool_rounds.json";
import { PROTOCOL_HEADER, PROTOCOL_VERSION } from "../protocol";
import { createAssistantClient } from "./create-assistant-client";

export interface Call {
  path: string;
  init: TransportInit;
}

export type Responder = (path: string, init: TransportInit) => Response | Promise<Response>;

const PROTOCOL = { [PROTOCOL_HEADER]: String(PROTOCOL_VERSION) };

export function json(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return Response.json(body, { status, headers: { ...PROTOCOL, ...headers } });
}

/**
 * A refusal of drawboy's by `code`.
 */
export function refusal(status: number, code: string, headers: Record<string, string> = {}): Response {
  return json({ error: { code, message: `refused: ${code}` } }, status, headers);
}

export function notFound(): Response {
  return json(errorFixture, 404);
}

/**
 * An answer of something in front of drawboy.
 */
export function gatewayError(): Response {
  return new Response("bad gateway", { status: 502 });
}

export function sse(frames: unknown[], headers: Record<string, string> = {}): Response {
  return new Response(frames.map(frame => `data: ${JSON.stringify(frame)}\n\n`).join(""), {
    status: 200,
    headers: {
      "content-type": "text/event-stream",
      ...PROTOCOL,
      ...headers
    }
  });
}

/**
 * A stream a test speaks on.
 */
export interface LiveStream {
  response: Response;
  push: (...frames: Frame[]) => void;
  close: () => void;
}

/**
 * A chat response whose frames the test pushes one by one.
 */
export function controlledStream(): LiveStream {
  let sink: ReadableStreamDefaultController<Uint8Array> | null = null;
  const encoder = new TextEncoder();
  const body = new ReadableStream<Uint8Array>({
    start: controller => {
      sink = controller;
    }
  });

  return {
    response: new Response(body, { status: 200, headers: { "content-type": "text/event-stream", ...PROTOCOL } }),
    push: (...frames) => {
      for (const frame of frames) {
        sink?.enqueue(encoder.encode(`data: ${JSON.stringify(frame)}\n\n`));
      }
    },
    close: () => {
      sink?.close();
    }
  };
}

/**
 * A request that never answers until its signal aborts.
 */
export function hanging(init: TransportInit): Promise<Response> {
  return new Promise((_resolve, reject) => {
    init.signal?.addEventListener("abort", () => {
      reject(new DOMException("aborted", "AbortError"));
    });
  });
}

/**
 * The status as recorded: its default model reads no images, and {@link READER} does.
 */
export const STATUS: AssistantStatus = statusFixture;
export const READER = "deepseek/deepseek-v4-flash";

/**
 * `respond`, on a server that says what it takes.
 */
export function withStatus(respond: Responder, status = STATUS): Responder {
  return (path, init) => path === "/status" ? json(status) : respond(path, init);
}

/**
 * A client whose requests `respond` answers, with every request and every error it raised.
 */
export function clientOf(
  respond: Responder,
  adapters: Partial<AssistantClientAdapters> = {},
  options: AssistantClientOptions = {}
) {
  const calls: Call[] = [];
  const errors: AssistantError[] = [];
  const client = createAssistantClient({
    transport: async (path, init) => {
      calls.push({ path, init });

      return await respond(path, init);
    },
    onError: error => {
      errors.push(error);
    },
    ...adapters
  }, { reconcilePauseMs: 0, ...options });

  return {
    client,
    calls,
    errors,
    codes: () => errors.map(error => error.code),
    paths: () => calls.map(call => call.path)
  };
}

/**
 * An answer that never comes.
 */
export const NEVER = new Promise<Response>(resolve => {
  void resolve;
});

export async function until(condition: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 200 && !condition(); attempt += 1) {
    await new Promise(resolve => {
      setTimeout(resolve, 5);
    });
  }

  expect(condition()).toBe(true);
}

export function chats(calls: Call[]): ChatRequest[] {
  return calls.filter(call => call.path === "/chat").map(call => call.init.body as ChatRequest);
}

/**
 * The id the client gave the message of its first send.
 */
export function messageIdOf(calls: Call[]): string {
  return chats(calls)[0]?.message_id ?? "";
}

export const recordedTurn = toolRounds as unknown as { frames: Frame[]; messages: UiMessage[] };
export const storedSession = sessionFixture as unknown as SessionDetail;

/**
 * The recorded turn's first frame, and the conversation it names.
 */
export const TURN_START = recordedTurn.frames[0] as Extract<Frame, { type: "turn_start" }>;
export const SESSION = TURN_START.session_id;

export const FINISH: Frame = { type: "finish", reason: "stop" };

export function userSaid(text: string): UiMessage {
  return { role: "user", parts: [{ type: "text", text }] };
}

export function replied(...parts: AssistantPart[]): UiMessage {
  return { role: "assistant", parts };
}

/**
 * The record of a conversation, `turn` naming the message of the turn that runs, `null` when none
 * does.
 */
export function recordOf(messages: UiMessage[], turn: string | null = null, id = SESSION): SessionDetail {
  return {
    ...storedSession,
    id,
    messages,
    turn_active: turn !== null,
    turn_message_id: turn,
    last_message_id: turn ?? storedSession.last_message_id
  };
}

const OUTCOMES: Partial<Record<ToolState, object>> = {
  output_available: { output: { saved: true } },
  output_error: { error: "no such note" }
};

/**
 * A call as the record holds it, ended in `state`.
 */
export function recordedCall(id: string, state: ToolState, extra: Partial<ToolPart> = {}): ToolPart {
  return {
    type: "tool",
    tool_call_id: id,
    name: "save_note",
    input: { id },
    ...extra,
    state,
    ...OUTCOMES[state]
  } as ToolPart;
}

export function inputOf(id: string): Frame {
  return {
    type: "tool_input_available",
    tool_call_id: id,
    name: "save_note",
    input: { id }
  };
}

/**
 * The approval `id` as the call `callId` shows it.
 */
export function asks(id: string, callId = "c1"): Frame {
  return {
    type: "interaction_request",
    tool_call_id: callId,
    name: "save_note",
    interaction: {
      id,
      kind: "approval",
      input: { id: callId }
    }
  };
}

export function resolves(id: string, answer: InteractionAnswer, callId = "c1"): Frame {
  return {
    type: "interaction_resolved",
    tool_call_id: callId,
    interaction_id: id,
    answer
  };
}

export const QUESTION: Extract<Interaction, { kind: "question" }> = {
  id: "i2",
  kind: "question",
  questions: [
    {
      id: "q1",
      question: "Which list?",
      multi_select: false,
      options: [{ id: "o1", label: "Shopping" }, { id: "o2", label: "Travel" }]
    }
  ]
};
