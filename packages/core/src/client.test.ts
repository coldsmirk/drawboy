// The client against the server's recorded payloads: turns from protocol/fixtures/turns and REST
// answers from protocol/fixtures/rest, served through a fake transport — a renamed or reshaped
// field on the server side fails here.

import type { AssistantClientAdapters, AssistantNotice, FrameLogEntry, ToolResult } from "./client";
import type { AssistantPart, AssistantStatus, ChatRequest, Frame, SessionDetail, ToolState, UiMessage } from "./protocol";
import type { TransportInit } from "./transport";

import { afterEach, describe, expect, it, vi } from "vitest";

import answerFixture from "../../../protocol/fixtures/rest/answer.json";
import cancelFixture from "../../../protocol/fixtures/rest/cancel.json";
import compactionFixture from "../../../protocol/fixtures/rest/compaction.json";
import errorFixture from "../../../protocol/fixtures/rest/error.json";
import messageFixture from "../../../protocol/fixtures/rest/message.json";
import sessionFixture from "../../../protocol/fixtures/rest/session.json";
import sessionsFixture from "../../../protocol/fixtures/rest/sessions.json";
import statusFixture from "../../../protocol/fixtures/rest/status.json";
import toolRounds from "../../../protocol/fixtures/turns/tool_rounds.json";
import { answersApproval, currentModel } from "./client";
import { createAssistantClient } from "./client/create-assistant-client";
import { TransportError } from "./transport";

interface Call {
  path: string;
  init: TransportInit;
}

type Responder = (path: string, init: TransportInit) => Response | Promise<Response>;

const PROTOCOL = { "x-drawboy-protocol": "4" };

function json(body: unknown, status = 200, headers: Record<string, string> = PROTOCOL): Response {
  return Response.json(body, {
    status,
    headers: { "content-type": "application/json", ...headers }
  });
}

function sse(frames: unknown[], headers: Record<string, string> = {}): Response {
  return new Response(frames.map(frame => `data: ${JSON.stringify(frame)}\n\n`).join(""), {
    status: 200,
    headers: {
      "content-type": "text/event-stream",
      ...PROTOCOL,
      ...headers
    }
  });
}

function wire(respond: Responder, extra: Partial<AssistantClientAdapters> = {}): {
  adapters: AssistantClientAdapters;
  calls: Call[];
  notices: AssistantNotice[];
} {
  const calls: Call[] = [];
  const notices: AssistantNotice[] = [];

  return {
    calls,
    notices,
    adapters: {
      transport: async (path, init) => {
        calls.push({ path, init });

        return await respond(path, init);
      },
      notify: notice => {
        notices.push(notice);
      },
      ...extra
    }
  };
}

const recordedTurn = toolRounds as unknown as { frames: Frame[]; messages: UiMessage[] };
const storedSession = sessionFixture as unknown as SessionDetail;

/**
 * A stream a test speaks on.
 */
interface LiveStream {
  response: Response;
  push: (...frames: unknown[]) => void;
  close: () => void;
}

/**
 * A chat response whose frames the test pushes one by one.
 */
function controlledStream(): LiveStream {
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
 * The refusal of an answer to a card that does not wait.
 */
function stale(): Response {
  return json({ error: { code: "stale_interaction", message: "gone" } }, 409);
}

/**
 * A request that never answers until its signal aborts.
 */
function hanging(init: TransportInit): Promise<Response> {
  return new Promise((_resolve, reject) => {
    init.signal?.addEventListener("abort", () => {
      reject(new DOMException("aborted", "AbortError"));
    });
  });
}

async function until(condition: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 200 && !condition(); attempt += 1) {
    await new Promise(resolve => {
      setTimeout(resolve, 5);
    });
  }

  expect(condition()).toBe(true);
}

function messageIdOf(call: Call | undefined): string {
  return (call?.init.body as { message_id: string }).message_id;
}

// The conversation the recorded turn's `turn_start` names.
const SESSION = (recordedTurn.frames[0] as Extract<Frame, { type: "turn_start" }>).session_id;

function userSaid(text: string): UiMessage {
  return { role: "user", parts: [{ type: "text", text }] };
}

function called(...parts: AssistantPart[]): UiMessage {
  return { role: "assistant", parts };
}

function recordedCall(id: string, state: ToolState): AssistantPart {
  return {
    type: "tool",
    tool_call_id: id,
    name: "save_note",
    input: { id },
    state,
    summary: `{"of":"${id}"}`
  };
}

// The record of a conversation, `turn` naming the message of the turn that runs, `null` when none
// does.
function recordOf(messages: UiMessage[], turn: string | null = null, id = SESSION): SessionDetail {
  return {
    ...storedSession,
    id,
    messages,
    turn_active: turn !== null,
    turn_message_id: turn,
    last_message_id: turn ?? storedSession.last_message_id
  };
}

function inputOf(id: string): Frame {
  return {
    type: "tool_input_available",
    id,
    name: "save_note",
    input: { id }
  };
}

function toldOf(results: ToolResult[]): Array<[string, ToolState]> {
  return results.map(result => [result.toolCallId, result.state]);
}

// A client whose chat stream the test speaks on, and whose reads of a session `read` answers.
function listening(read: (path: string, calls: Call[]) => Response) {
  const live = controlledStream();
  const results: ToolResult[] = [];
  const wired = wire(path => path === "/chat" ? live.response : read(path, wired.calls), {
    onToolResult: result => {
      results.push(result);
    }
  });

  return {
    ...wired,
    client: createAssistantClient(wired.adapters, { reconcilePauseMs: 0 }),
    live,
    results
  };
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("createAssistantClient", () => {
  it("streams a recorded turn into exactly the server's messages", async () => {
    const { adapters, calls } = wire(() => sse(recordedTurn.frames));
    const client = createAssistantClient(adapters);
    const user = recordedTurn.messages[0] as { parts: Array<{ text: string }> };
    const resolution = await client.send(user.parts[0]?.text ?? "");

    expect(resolution).toBe("completed");

    const state = client.getState();

    expect(state.messages).toStrictEqual(recordedTurn.messages);
    expect(state.status).toBe("idle");
    expect(state.sessionId).toBe("11111111-1111-1111-1111-111111111111");
    expect(state.usage?.source).toBe("reported");

    // A new conversation's id and the message's id are the client's own.
    const body = calls[0]?.init.body as { session_id: string; message_id: string };

    expect(body.session_id).toBeTypeOf("string");
    expect(body.message_id).toBeTypeOf("string");
  });

  it("reads sessions, status, and a stored session as the server writes them", async () => {
    const { adapters, calls } = wire(path => json(path.startsWith("/sessions?") || path === "/sessions"
      ? sessionsFixture
      : path === "/status" ? statusFixture : sessionFixture));
    const client = createAssistantClient(adapters);
    const page = await client.fetchSessions("cursor-1", 20);

    expect(calls[0]?.path).toBe("/sessions?cursor=cursor-1&limit=20");
    expect(page.sessions[0]?.title).toBe(sessionsFixture.sessions[0]?.title);
    expect(page.next_cursor).toBeNull();

    const status = await client.refreshStatus();

    expect(status?.limits.max_answer_bytes).toBe(statusFixture.limits.max_answer_bytes);
    expect(client.getState().assistant).toEqual(statusFixture);

    await client.openSession("session-1");

    const state = client.getState();

    expect(state.sessionId).toBe("session-1");
    expect(state.messages).toStrictEqual(storedSession.messages);
    expect(state.usage).toEqual({
      used: sessionFixture.context.tokens,
      max: sessionFixture.context.window,
      source: sessionFixture.context.source
    });
    expect(state.loadingSession).toBe(false);
    expect(state.status).toBe("idle");
  });

  it("appends a manual compaction's seam and its estimate", async () => {
    const { adapters } = wire(path => json(path.endsWith("/compact") ? compactionFixture : sessionFixture));
    const client = createAssistantClient(adapters);

    await client.openSession("session-1");
    await client.compactSession();

    const state = client.getState();

    expect(state.messages.at(-1)).toEqual({
      role: "compaction",
      mode: compactionFixture.mode,
      memo: compactionFixture.memo
    });
    expect(state.usage?.source).toBe("estimated");
    expect(state.compactingSession).toBeNull();
  });

  it("rolls a refused send back and keeps the refusal as the notice", async () => {
    const { adapters, notices } = wire(() => json(errorFixture, 404));
    const client = createAssistantClient(adapters);
    const resolution = await client.send("hello");

    expect(resolution).toBe("rolled_back");
    expect(client.getState().messages).toEqual([]);
    expect(client.getState().sessionId).toBeNull();
    expect(notices[0]?.code).toBe("send_rejected");
    expect(client.getState().notice).toBe(notices[0]);

    const error = notices[0]?.error;

    expect(error).toBeInstanceOf(TransportError);
    expect((error as TransportError).code).toBe(errorFixture.error.code);

    client.dismissNotice();
    expect(client.getState().notice).toBeNull();
  });

  it("rolls back drawboy's own 5xx refusal", async () => {
    const {
      adapters,
      calls,
      notices
    } = wire(() => json({ error: { code: "storage_unavailable", message: "down" } }, 503));
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });

    expect(await client.send("hello")).toBe("rolled_back");
    expect(calls).toHaveLength(1);
    expect(notices.map(notice => notice.code)).toEqual(["send_rejected"]);
  });

  it("reads a gateway's 5xx back instead of trusting it", async () => {
    const { adapters, calls } = wire(path => {
      if (path === "/chat") {
        return new Response("bad gateway", { status: 502 });
      }

      // The send landed behind the gateway: the server recorded it.
      return json({ ...sessionFixture, last_message_id: messageIdOf(calls[0]) });
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });

    expect(await client.send("hello")).toBe("completed");
    expect(calls.map(call => call.init.method)).toEqual(["POST", "GET", "GET"]);
    expect(client.getState().messages).toStrictEqual(storedSession.messages);
  });

  it("logs every frame it applies, and how each stream ended", async () => {
    const started = recordedTurn.frames.slice(0, 5);
    let broken = false;
    const { adapters } = wire(path => {
      if (path !== "/chat") {
        return json(sessionFixture);
      }

      return sse(broken ? started : recordedTurn.frames);
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });
    const log: FrameLogEntry[] = [];
    const unsubscribe = client.subscribeFrames(entry => {
      log.push(entry);
    });

    await client.send("hello");
    broken = true;
    await client.send("again");
    unsubscribe();
    await client.send("unheard");

    const kinds = log.map(entry => entry.kind === "frame" ? entry.frame.type : `end:${entry.finished}`);

    expect(kinds).toStrictEqual([
      ...recordedTurn.frames.map(frame => frame.type),
      "end:true",
      ...started.map(frame => frame.type),
      "end:false"
    ]);
  });

  it("reads a session's record past the session cache", async () => {
    const cached = vi.fn(() => Promise.resolve(storedSession));
    const { adapters, calls } = wire(() => json(sessionFixture), {
      sessionCache: {
        fetchSession: cached,
        invalidateSession: vi.fn(),
        invalidateSessions: vi.fn()
      }
    });
    const client = createAssistantClient(adapters);

    await expect(client.readSession(storedSession.id)).resolves.toStrictEqual(storedSession);
    expect(cached).not.toHaveBeenCalled();
    expect(calls.map(call => call.path)).toStrictEqual([`/sessions/${storedSession.id}`]);
  });

  it("shows what the server recorded when the stream breaks mid-turn", async () => {
    const started = recordedTurn.frames.slice(0, 5);
    const { adapters, calls } = wire(path => path === "/chat" ? sse(started) : json(sessionFixture));
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });

    await client.send("hello");

    expect(calls.at(-1)?.path).toBe("/sessions/11111111-1111-1111-1111-111111111111");
    expect(client.getState().messages).toStrictEqual(storedSession.messages);
    expect(client.getState().status).toBe("idle");
  });

  it("watches a turn that runs on after its stream broke", async () => {
    const started = recordedTurn.frames.slice(0, 5);
    let active = true;
    const { adapters, calls } = wire(path => {
      if (path === "/chat") {
        return sse(started);
      }

      return json({
        ...sessionFixture,
        turn_active: active,
        turn_message_id: active ? messageIdOf(calls[0]) : null
      });
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });
    const sending = client.send("hello");

    await until(() => client.getState().status === "observing");
    // While the server runs it, the view keeps what it streamed.
    expect(client.getState().messages.length).toBeGreaterThan(1);
    active = false;
    expect(await sending).toBe("completed");
    expect(client.getState().status).toBe("idle");
    expect(client.getState().messages).toStrictEqual(storedSession.messages);
  });

  it("rolls back a send the server never received", async () => {
    const { adapters, notices } = wire(path => {
      if (path === "/chat") {
        throw new TypeError("network down");
      }

      return json(errorFixture, 404);
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });

    expect(await client.send("hello")).toBe("rolled_back");
    expect(notices.map(notice => notice.code)).toContain("send_never_landed");
  });

  it("keeps a send another tab's turn followed, finding it by its id", async () => {
    const {
      adapters,
      calls,
      notices
    } = wire(path => {
      if (path === "/chat") {
        throw new TypeError("the response was lost");
      }

      if (path.includes("/messages/")) {
        return json(messageFixture);
      }

      // Another tab's turn followed this send: neither of the session's ids names it any more.
      return json({
        ...sessionFixture,
        last_message_id: "another-tab",
        turn_message_id: null
      });
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });

    expect(await client.send("delete one record")).toBe("completed");
    expect(client.takeHandedBack()).toStrictEqual([]);
    expect(notices.map(notice => notice.code)).not.toContain("send_never_landed");

    const { session_id: sessionId, message_id: messageId } = calls[0]?.init.body as ChatRequest;

    expect(calls.map(call => call.path)).toContain(`/sessions/${sessionId}/messages/${messageId}`);
    expect(client.getState().messages).toStrictEqual(storedSession.messages);
  });

  it("rolls back a send the session's record does not hold", async () => {
    const { adapters, notices } = wire(path => {
      if (path === "/chat") {
        throw new TypeError("the response was lost");
      }

      if (path.includes("/messages/")) {
        return json(errorFixture, 404);
      }

      return json({
        ...sessionFixture,
        last_message_id: "another-tab",
        turn_message_id: null
      });
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });

    expect(await client.send("hello")).toBe("rolled_back");
    expect(client.takeHandedBack().map(message => message.text)).toStrictEqual(["hello"]);
    expect(notices.map(notice => notice.code)).toContain("send_never_landed");
  });

  it("queues a message sent during a turn and sends it after", async () => {
    const { promise: gate, resolve: release } = Promise.withResolvers<undefined>();
    const { adapters, calls } = wire(async () => {
      if (calls.length === 1) {
        await gate;
      }

      return sse(recordedTurn.frames);
    });
    const client = createAssistantClient(adapters);
    const first = client.send("one");

    expect(await client.send("two")).toBe("queued");
    expect(client.getState().queue.map(message => message.text)).toEqual(["two"]);
    release(undefined);
    await first;
    await until(() => calls.filter(call => call.path === "/chat").length === 2 && client.getState().status === "idle");

    expect(client.getState().queue).toEqual([]);
  });

  it("cancels a started turn through the server", async () => {
    const live = controlledStream();
    const { adapters, calls } = wire(path => {
      if (path.endsWith("/cancel")) {
        live.push({ type: "abort", reason: "cancelled" }, { type: "finish", reason: "aborted" });
        live.close();

        return json(cancelFixture);
      }

      return live.response;
    });
    const client = createAssistantClient(adapters);
    const sending = client.send("hello");

    live.push(recordedTurn.frames[0]);
    await until(() => client.getState().status === "streaming");
    expect(await client.send("later")).toBe("queued");

    await client.cancel();
    await sending;

    // The queued follow-up comes back to the user rather than going out.
    expect(client.takeHandedBack().map(message => message.text)).toEqual(["later"]);
    expect(client.getState().handedBack).toEqual([]);
    expect(calls.map(call => call.path)).toEqual([
      "/chat",
      "/sessions/11111111-1111-1111-1111-111111111111/cancel"
    ]);
    // The stop names the turn it stops.
    expect(calls[1]?.init.body).toEqual({ message_id: messageIdOf(calls[0]) });
    expect(client.getState().messages.at(-1)).toEqual({ role: "assistant", parts: [{ type: "notice", code: "cancelled" }] });
    expect(client.getState().status).toBe("idle");
  });

  it("stops a send the server has not started on its own stream, once turn_start names it", async () => {
    const live = controlledStream();
    const { adapters, calls } = wire(path => {
      if (path.endsWith("/cancel")) {
        live.push({ type: "abort", reason: "cancelled" }, { type: "finish", reason: "aborted" });
        live.close();

        return json({ status: "requested" });
      }

      return live.response;
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });
    const sending = client.send("hello");

    await until(() => client.getState().status === "sending");
    await client.cancel();

    // The stop waits: nothing is dropped, nothing is read back.
    expect(calls.map(call => call.path)).toEqual(["/chat"]);
    expect(client.getState().cancelling).toBe(true);

    live.push(recordedTurn.frames[0]);

    expect(await sending).toBe("completed");
    expect(calls.map(call => call.path)).toEqual([
      "/chat",
      "/sessions/11111111-1111-1111-1111-111111111111/cancel"
    ]);
    expect(calls[1]?.init.body).toEqual({ message_id: messageIdOf(calls[0]) });
    expect(client.getState().messages.at(-1)).toEqual({ role: "assistant", parts: [{ type: "notice", code: "cancelled" }] });
    expect(client.getState().status).toBe("idle");
    expect(client.getState().cancelling).toBe(false);
  });

  it("drops a stopped send the server stays silent on, and hands it back quietly", async () => {
    const { adapters, notices } = wire((path, init) => path === "/chat" ? hanging(init) : json(errorFixture, 404));
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0, cancelGraceMs: 0 });
    const sending = client.send("hello");

    await until(() => client.getState().status === "sending");
    await client.cancel();

    expect(await sending).toBe("rolled_back");
    expect(client.getState().messages).toEqual([]);
    expect(client.takeHandedBack().map(message => message.text)).toEqual(["hello"]);
    expect(notices).toEqual([]);
  });

  it("hands back a queued message the server refused", async () => {
    let sends = 0;
    const { adapters, notices } = wire(path => {
      if (path !== "/chat") {
        return json(sessionFixture);
      }

      sends += 1;

      return sends === 1 ? sse(recordedTurn.frames) : json(errorFixture, 422);
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });
    const first = client.send("first");

    expect(await client.send("second")).toBe("queued");
    await first;
    await until(() => client.getState().status === "idle" && sends === 2);

    expect(client.takeHandedBack().map(message => message.text)).toEqual(["second"]);
    expect(notices.map(notice => notice.code)).toEqual(["send_rejected"]);
  });

  it("hands back what was queued in a view that was left", async () => {
    const live = controlledStream();
    const { adapters } = wire(path => path === "/chat" ? live.response : json(sessionFixture));
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });

    void client.send("hello");
    live.push(recordedTurn.frames[0]);
    await until(() => client.getState().status === "streaming");
    expect(await client.send("later")).toBe("queued");

    client.newSession();

    expect(client.getState().queue).toEqual([]);
    expect(client.takeHandedBack().map(message => message.text)).toEqual(["later"]);
  });

  it("delivers an early cancel once the read-back finds the turn running after all", async () => {
    let active = true;
    const { adapters, calls } = wire((path, init) => {
      if (path === "/chat") {
        return hanging(init);
      }

      if (path.endsWith("/cancel")) {
        active = false;

        return json(cancelFixture);
      }

      // The request had reached the server before the cancel dropped it.
      return json({
        ...sessionFixture,
        turn_active: active,
        turn_message_id: active ? messageIdOf(calls[0]) : null
      });
    });
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0, cancelGraceMs: 0 });
    const sending = client.send("hello");

    await until(() => client.getState().status === "sending");
    await client.cancel();
    await sending;

    const cancel = calls.find(call => call.path.endsWith("/cancel") && call.init.method === "POST");

    expect(cancel?.init.body).toEqual({ message_id: messageIdOf(calls[0]) });
    expect(client.getState().status).toBe("idle");
    expect(client.getState().cancelling).toBe(false);
    expect(client.getState().messages).toStrictEqual(storedSession.messages);
  });

  it("watches a session opened mid-turn, holding sends until the turn ends", async () => {
    let active = true;
    const { adapters, calls } = wire(path => path === "/chat"
      ? sse(recordedTurn.frames)
      : json({
          ...sessionFixture,
          turn_active: active,
          turn_message_id: active ? "elsewhere" : null
        }));
    const client = createAssistantClient(adapters, { reconcilePauseMs: 0 });
    const opening = client.openSession("session-1");

    await until(() => client.getState().status === "observing");
    expect(await client.send("after it")).toBe("queued");
    expect(calls.some(call => call.path === "/chat")).toBe(false);
    active = false;
    await opening;
    await until(() => calls.some(call => call.path === "/chat") && client.getState().status === "idle");
  });

  it("stops a watched turn by its id, reading its end at once", async () => {
    let active = true;
    const { adapters, calls } = wire(path => {
      if (path.endsWith("/cancel")) {
        active = false;

        return json({ status: "requested" });
      }

      return json({
        ...sessionFixture,
        turn_active: active,
        turn_message_id: active ? "elsewhere" : null
      });
    });
    // A pause far longer than the test waits: only the stop's wake reads the end in time.
    const client = createAssistantClient(adapters, { reconcilePauseMs: 60_000 });

    void client.openSession("session-1");
    await until(() => client.getState().status === "observing");
    await client.cancel();

    expect(calls.find(call => call.path.endsWith("/cancel"))?.init.body).toEqual({ message_id: "elsewhere" });
    await until(() => client.getState().status === "idle");
    expect(client.getState().cancelling).toBe(false);
  });

  it("keeps a turn going when the host's session cache throws", async () => {
    const reported = vi.fn<(error: unknown) => void>();

    vi.stubGlobal("reportError", reported);

    const { adapters } = wire(() => sse(recordedTurn.frames), {
      sessionCache: {
        fetchSession: () => Promise.resolve(storedSession),
        invalidateSession: () => {
          throw new Error("host bug");
        },
        invalidateSessions: vi.fn()
      }
    });
    const client = createAssistantClient(adapters);

    expect(await client.send("hello")).toBe("completed");
    expect(client.getState().status).toBe("idle");
    expect(reported).toHaveBeenCalledOnce();
  });

  it("leaves the session the view streams as it is when it is opened again", async () => {
    const live = controlledStream();
    const { adapters, calls } = wire(() => live.response);
    const client = createAssistantClient(adapters);

    void client.send("hello");
    live.push(recordedTurn.frames[0]);
    await until(() => client.getState().status === "streaming");
    await client.openSession("11111111-1111-1111-1111-111111111111");

    expect(client.getState().status).toBe("streaming");
    expect(calls).toHaveLength(1);
    live.push({ type: "finish", reason: "stop" });
    live.close();
  });

  it("keeps a card while its answer travels, and for another try when it does not land", async () => {
    const live = controlledStream();
    let answerStatus = 500;
    const { promise: answerGate, resolve: openAnswer } = Promise.withResolvers<undefined>();
    const { adapters, notices } = wire(async path => {
      if (path.includes("/interactions/")) {
        await answerGate;

        if (answerStatus !== 200) {
          return json({ error: { code: "storage_unavailable", message: "down" } }, answerStatus);
        }

        live.push({
          type: "interaction_resolved",
          id: "i1",
          tool_call_id: "c1"
        }, { type: "finish", reason: "stop" });
        live.close();

        return json(answerFixture);
      }

      return live.response;
    });
    const client = createAssistantClient(adapters);
    const sending = client.send("save it");

    live.push(recordedTurn.frames[0], {
      type: "interaction_request",
      id: "i1",
      tool_call_id: "c1",
      kind: "approval",
      name: "save_note",
      payload: {}
    });
    await until(() => client.getState().pendingInteraction !== null);

    const answering = client.answerInteraction({ approved: true });

    expect(client.getState().answering).toBe(true);
    expect(client.getState().pendingInteraction?.id).toBe("i1");
    openAnswer(undefined);
    await answering;
    expect(client.getState().pendingInteraction?.id).toBe("i1");
    expect(client.getState().answering).toBe(false);
    expect(notices.map(notice => notice.code)).toContain("interaction_failed");

    answerStatus = 200;
    await client.answerInteraction({ approved: true });
    await sending;
    expect(client.getState().pendingInteraction).toBeNull();
    expect(client.getState().answering).toBe(false);
  });

  it("keeps the live view — its stream and its card — when another conversation fails to load", async () => {
    const live = controlledStream();
    const { adapters, notices } = wire(path => path === "/chat"
      ? live.response
      : json({ error: { code: "storage_unavailable", message: "down" } }, 503));
    const client = createAssistantClient(adapters);

    void client.send("save it");
    live.push(recordedTurn.frames[0], {
      type: "interaction_request",
      id: "i1",
      tool_call_id: "c1",
      kind: "approval",
      name: "save_note",
      payload: {}
    });
    await until(() => client.getState().pendingInteraction !== null);

    const { sessionId } = client.getState();

    await client.openSession("elsewhere");

    const state = client.getState();

    expect(notices.map(notice => notice.code)).toContain("session_load_failed");
    expect(state.loadingSession).toBe(false);
    expect(state.sessionId).toBe(sessionId);
    expect(state.status).toBe("streaming");
    expect(state.pendingInteraction?.id).toBe("i1");
    // The stream still runs: its frames still land.
    live.push({
      type: "interaction_resolved",
      id: "i1",
      tool_call_id: "c1"
    }, { type: "finish", reason: "stop" });
    live.close();
    await until(() => client.getState().status === "idle");
    expect(client.getState().pendingInteraction).toBeNull();
  });

  it("reads the fold from the server when the view was reopened before the compaction answered", async () => {
    const { promise: gate, resolve: answer } = Promise.withResolvers<undefined>();
    const seam: UiMessage = {
      role: "compaction",
      mode: "summary",
      memo: compactionFixture.memo ?? undefined
    };
    const folded = { ...sessionFixture, messages: [...storedSession.messages, seam] };
    let compacted = false;
    const { adapters } = wire(async path => {
      if (path.endsWith("/compact")) {
        compacted = true;
        await gate;

        return json(compactionFixture);
      }

      if (path === "/sessions/other") {
        return json({ ...sessionFixture, id: "other" });
      }

      return json(compacted ? folded : sessionFixture);
    });
    const client = createAssistantClient(adapters);
    const seams = (): number => client.getState().messages.filter(message => message.role === "compaction").length;

    await client.openSession(sessionFixture.id);

    const compacting = client.compactSession();

    await until(() => compacted);
    // Away and back while the fold is saved: the reopened view already reads it.
    await client.openSession("other");
    await client.openSession(sessionFixture.id);
    expect(seams()).toBe(1);
    answer(undefined);
    await compacting;
    expect(seams()).toBe(1);
  });

  describe("while an approval waits", () => {
    const card = {
      type: "interaction_request",
      id: "i1",
      tool_call_id: "c1",
      kind: "approval",
      name: "save_note",
      payload: {}
    };

    // A turn whose approval waits, answered by `respond`, and read back from `record`.
    async function parked(respond: (live: LiveStream) => Response, record: () => Response = () => json(storedSession)) {
      const live = controlledStream();
      const wired = wire(path => {
        if (path.includes("/interactions/")) {
          return respond(live);
        }

        return path.startsWith("/sessions/") ? record() : live.response;
      });
      const client = createAssistantClient(wired.adapters, { reconcilePauseMs: 5 });

      void client.send("save it");
      live.push(recordedTurn.frames[0], card);
      await until(() => client.getState().pendingInteraction !== null);

      return {
        ...wired,
        client,
        live
      };
    }

    it("answers it with what is sent, in the same turn", async () => {
      const { client, calls } = await parked(() => json(answerFixture));

      expect(answersApproval(client.getState())).toBe(true);
      expect(await client.send("  call it Shopping ")).toBe("answered");

      expect(calls.at(-1)?.init.body).toEqual({ approved: false, words: "call it Shopping" });
      expect(client.getState().queue).toEqual([]);
      expect(client.getState().status).toBe("streaming");
      expect(answersApproval(client.getState())).toBe(false);
    });

    it("keeps the card, inert, until the stream lets it go", async () => {
      const { client, live } = await parked(() => json(answerFixture));

      expect(await client.send("call it Shopping")).toBe("answered");
      expect(client.getState()).toMatchObject({ pendingInteraction: { id: "i1" }, answering: true });

      live.push({
        type: "interaction_resolved",
        id: "i1",
        tool_call_id: "c1"
      });
      await until(() => client.getState().pendingInteraction === null);
      expect(client.getState().answering).toBe(false);
    });

    it("takes the stream's word for an answer whose response was lost", async () => {
      const {
        client,
        live,
        notices
      } = await parked(() => {
        live.push({
          type: "interaction_resolved",
          id: "i1",
          tool_call_id: "c1"
        }, { ...card, id: "i2" });

        throw new TypeError("network error");
      });

      expect(await client.send("call it Shopping")).toBe("answered");
      expect(client.getState().handedBack).toEqual([]);
      expect(notices).toEqual([]);
      // The next card waits, and nothing was said of it.
      await until(() => client.getState().pendingInteraction?.id === "i2");
      expect(client.getState().answering).toBe(false);
    });

    it("sends an answer again whose request broke off, and takes the stream's word where the card is gone", async () => {
      const responses: Array<(live: LiveStream) => Response> = [
        () => { throw new TypeError("network error"); },
        () => new Response("bad gateway", { status: 502 }),
        live => {
          // The word comes after the refusal, which alone says nothing.
          setTimeout(() => {
            live.push({
              type: "interaction_resolved",
              id: "i1",
              tool_call_id: "c1"
            });
          }, 20);

          return stale();
        }
      ];
      const {
        client,
        calls,
        notices
      } = await parked(live => responses.shift()!(live));

      expect(await client.send("call it Shopping")).toBe("answered");
      expect(calls.filter(call => call.path.includes("/interactions/")).map(call => call.init.body))
        .toEqual(Array.from({ length: 3 }, () => { return { approved: false, words: "call it Shopping" }; }));
      expect(client.getState().handedBack).toEqual([]);
      expect(notices).toEqual([]);
    });

    // The network cuts the answer's request and the stream at once; a second sending finds no card,
    // and the turn's record holds the call as `recorded`.
    async function cutOff(recorded: object) {
      const responses: Array<(live: LiveStream) => Response> = [
        live => {
          live.close();

          throw new TypeError("network error");
        },
        stale
      ];
      const { client, notices } = await parked(live => responses.shift()!(live), () => json({
        ...storedSession,
        turn_active: false,
        messages: [
          { role: "user", parts: [{ type: "text", text: "save it" }] },
          {
            role: "assistant",
            parts: [
              {
                type: "tool",
                tool_call_id: "c1",
                name: "save_note",
                input: {},
                asked: "approval",
                summary: "",
                ...recorded
              }
            ]
          }
        ]
      }));
      const resolution = await client.send("call it Shopping");

      return {
        resolution,
        handedBack: client.takeHandedBack().map(message => message.text),
        notices: notices.map(notice => notice.code)
      };
    }

    it("hands the words back where the turn ended with the connection that carried them", async () => {
      expect(await cutOff({ state: "interrupted" })).toEqual({
        resolution: "rolled_back",
        handedBack: ["call it Shopping"],
        notices: ["interaction_failed"]
      });
    });

    it("takes the record's word for an answer whose stream broke as well", async () => {
      expect(await cutOff({ state: "output_denied", words: "call it Shopping" })).toEqual({
        resolution: "answered",
        handedBack: [],
        notices: []
      });
    });

    it("gives up an answer no sending of which gets a word", async () => {
      const { client, notices } = await parked(() => {
        throw new TypeError("network error");
      });

      expect(await client.send("call it Shopping")).toBe("rolled_back");
      expect(client.takeHandedBack().map(message => message.text)).toEqual(["call it Shopping"]);
      expect(client.getState()).toMatchObject({ pendingInteraction: { id: "i1" }, answering: false });
      expect(notices.map(notice => notice.code)).toEqual(["interaction_failed"]);
    });

    it("hands the words back when they do not go through", async () => {
      const { client, notices } = await parked(stale);

      expect(await client.send("call it Shopping")).toBe("rolled_back");
      expect(client.takeHandedBack().map(message => message.text)).toEqual(["call it Shopping"]);
      expect(notices.map(notice => notice.code)).toEqual(["interaction_failed"]);
    });

    it("queues a message with images, which no answer carries, and one sent behind an answer", async () => {
      const { client, calls } = await parked(() => json(answerFixture));
      const image = { media_type: "image/png", data: "iVBORw0KGgo=" };

      expect(await client.send("like this", { attachments: [image] })).toBe("queued");

      const answering = client.send("call it Shopping");

      expect(await client.send("and then list them")).toBe("queued");
      await answering;
      expect(client.getState().queue.map(message => message.text)).toEqual(["like this", "and then list them"]);
      expect(calls.filter(call => call.path.includes("/interactions/"))).toHaveLength(1);
    });

    it("queues behind a question, which its card alone answers", async () => {
      const { client, live } = await parked(() => json(answerFixture));

      live.push({
        type: "interaction_resolved",
        id: "i1",
        tool_call_id: "c1"
      }, {
        ...card,
        id: "i2",
        kind: "question"
      });
      await until(() => client.getState().pendingInteraction?.id === "i2");

      expect(await client.send("later")).toBe("queued");
    });
  });

  it("asks the latest question again, its images with it, under the record of the first", async () => {
    const failed: Frame[] = [
      recordedTurn.frames[0]!,
      {
        type: "error",
        code: "overloaded",
        message: "busy"
      },
      { type: "finish", reason: "error" }
    ];
    const { adapters, calls } = wire(() => sse(failed));
    const client = createAssistantClient(adapters);
    const image = { media_type: "image/png", data: "iVBORw0KGgo=" };

    expect(await client.askAgain()).toBe("refused");
    await client.send("what is this?", { attachments: [image] });
    // The message is drawn from what was sent, whatever the host says of it.
    expect(client.getState().messages[0]).toEqual({
      role: "user",
      parts: [{ type: "image", src: "data:image/png;base64,iVBORw0KGgo=" }, { type: "text", text: "what is this?" }]
    });
    expect(await client.askAgain({ page: "notes" })).toBe("completed");

    const [first, second] = calls.map(call => call.init.body as ChatRequest);

    expect(second).toMatchObject({
      session_id: client.getState().sessionId,
      message: "what is this?",
      attachments: [image],
      context: { page: "notes" }
    });
    expect(second?.message_id).not.toBe(first?.message_id);
    expect(client.getState().messages.map(message => message.role)).toEqual(["user", "assistant", "user", "assistant"]);
    expect(client.getState().messages[2]).toEqual(client.getState().messages[0]);
  });

  it("puts a host's words in the draft, unsent, and nothing for none", () => {
    const { adapters, calls } = wire(() => json({}));
    const client = createAssistantClient(adapters);

    client.fillDraft(" ");
    expect(client.getState().handedBack).toEqual([]);
    client.fillDraft("add a field");
    expect(client.takeHandedBack().map(message => message.text)).toEqual(["add a field"]);
    expect(calls).toEqual([]);
  });

  it("leaves a card the server says no longer waits to the stream, inert", async () => {
    const live = controlledStream();
    const { adapters } = wire(path => path.includes("/interactions/")
      ? json({ error: { code: "stale_interaction", message: "gone" } }, 409)
      : live.response);
    const client = createAssistantClient(adapters);

    void client.send("save it");
    live.push(recordedTurn.frames[0], {
      type: "interaction_request",
      id: "i1",
      tool_call_id: "c1",
      kind: "approval",
      name: "save_note",
      payload: {}
    });
    await until(() => client.getState().pendingInteraction !== null);
    await client.answerInteraction({ approved: false });

    expect(client.getState()).toMatchObject({ pendingInteraction: { id: "i1" }, answering: true });
    live.push({ type: "finish", reason: "stop" });
    live.close();
    await until(() => client.getState().status === "idle");
    expect(client.getState().pendingInteraction).toBeNull();
  });

  it("hands every 401 to the host instead of raising a notice", async () => {
    const unauthorized: TransportError[] = [];
    const refusal = { error: { code: "unauthenticated", message: "sign in" } };
    const { adapters, notices } = wire(() => json(refusal, 401), {
      onUnauthorized: error => {
        unauthorized.push(error);
      }
    });
    const client = createAssistantClient(adapters);

    expect(await client.send("hello")).toBe("rolled_back");
    await expect(client.fetchSessions()).rejects.toBeInstanceOf(TransportError);
    expect(await client.refreshStatus()).toBeNull();

    expect(unauthorized.map(error => error.code)).toEqual(["unauthenticated", "unauthenticated", "unauthenticated"]);
    expect(notices).toEqual([]);
  });

  it("reports settled calls with their input, isolating a host callback that throws", async () => {
    const reported = vi.fn<(error: unknown) => void>();
    const results: ToolResult[] = [];

    vi.stubGlobal("reportError", reported);

    const { adapters } = wire(() => sse(recordedTurn.frames), {
      onToolResult: result => {
        results.push(result);

        throw new Error("host bug");
      }
    });
    const client = createAssistantClient(adapters);
    const user = recordedTurn.messages[0] as { parts: Array<{ text: string }> };

    expect(await client.send(user.parts[0]?.text ?? "")).toBe("completed");
    expect(client.getState().messages).toStrictEqual(recordedTurn.messages);
    expect(results.map(result => result.state)).toEqual(["output_available", "output_available"]);
    expect(results[0]?.input).not.toBeNull();
    expect(reported).toHaveBeenCalledTimes(2);
  });

  describe("a call that ends without the view hearing it", () => {
    it.each([
      { read: "the turn has ended", runningReads: 0 },
      { read: "the turn runs on", runningReads: 2 }
    ])("tells of it from the record, once, when the stream broke after an approval and $read", async ({ runningReads }) => {
      const running = [userSaid("save it"), called(recordedCall("c1", "output_unknown"))];
      const ended = [userSaid("save it"), called(recordedCall("c1", "output_available"), recordedCall("c2", "output_error"))];
      let reads = 0;
      const {
        client,
        live,
        results
      } = listening((_path, calls) => {
        reads += 1;

        const record = reads <= runningReads ? recordOf(running, messageIdOf(calls[0])) : recordOf(ended);

        return json(record);
      });
      const sending = client.send("save it");

      live.push(recordedTurn.frames[0], { type: "step_start" }, inputOf("c1"), {
        type: "interaction_request",
        id: "i1",
        tool_call_id: "c1",
        kind: "approval",
        name: "save_note",
        payload: {}
      }, {
        type: "interaction_resolved",
        id: "i1",
        tool_call_id: "c1"
      });
      await until(() => client.getState().pendingInteraction === null && client.getState().status === "streaming");
      expect(results).toEqual([]);
      live.close();
      await sending;

      expect(results).toEqual([
        {
          toolCallId: "c1",
          name: "save_note",
          input: { id: "c1" },
          state: "output_available",
          summary: "{\"of\":\"c1\"}"
        },
        {
          toolCallId: "c2",
          name: "save_note",
          input: { id: "c2" },
          state: "output_error",
          summary: "{\"of\":\"c2\"}"
        }
      ]);

      // Reading the conversation again tells nothing new.
      await client.openSession(SESSION);
      expect(results).toHaveLength(2);
    });

    it("tells nothing twice of a call the stream had settled before it broke", async () => {
      const record = recordOf([
        userSaid("save it"),
        called(recordedCall("c1", "output_available"), recordedCall("c2", "output_available"))
      ]);
      const {
        client,
        live,
        results
      } = listening(() => json(record));
      const sending = client.send("save it");

      live.push(recordedTurn.frames[0], { type: "step_start" }, inputOf("c1"), {
        type: "tool_output_available",
        id: "c1",
        name: "save_note",
        summary: "{}"
      });
      await until(() => results.length === 1);
      live.close();
      await sending;

      expect(toldOf(results)).toEqual([["c1", "output_available"], ["c2", "output_available"]]);
    });

    it("tells of a watched turn's calls as it ends, not of those ended when it was opened", async () => {
      const earlier = [userSaid("earlier"), called(recordedCall("c0", "output_unknown")), userSaid("now")];
      const running = recordOf([
        ...earlier,
        called(recordedCall("c1", "output_available"), recordedCall("c2", "output_unknown"), recordedCall("c3", "interrupted"))
      ], "m2");
      const ended = recordOf([
        ...earlier,
        called(
          recordedCall("c1", "output_available"),
          recordedCall("c2", "output_available"),
          recordedCall("c3", "interrupted"),
          recordedCall("c4", "output_denied")
        )
      ]);
      let turnRuns = true;
      const { client, results } = listening(() => {
        const record = turnRuns ? running : ended;

        return json(record);
      });
      const opening = client.openSession(SESSION);

      await until(() => client.getState().status === "observing");
      expect(results).toEqual([]);
      turnRuns = false;
      await opening;

      expect(toldOf(results)).toEqual([["c2", "output_available"], ["c3", "interrupted"], ["c4", "output_denied"]]);
    });

    it("tells nothing as another conversation takes the view's place", async () => {
      const mine = recordOf([userSaid("save it"), called(recordedCall("c1", "output_available"))]);
      const other = recordOf([userSaid("hi"), called(recordedCall("c5", "output_available"))], null, "other");
      const {
        client,
        live,
        results
      } = listening(path => {
        const record = path === "/sessions/other" ? other : mine;

        return json(record);
      });

      void client.send("save it");
      live.push(recordedTurn.frames[0], { type: "step_start" }, inputOf("c1"));
      await until(() => client.getState().messages.length === 2);
      await client.openSession("other");
      await client.openSession(SESSION);
      live.close();

      expect(results).toEqual([]);
    });

    it("tells of a call the view gave up on, once the record is read", async () => {
      const record = recordOf([userSaid("save it"), called(recordedCall("c1", "output_available"))]);
      let reachable = false;
      const {
        client,
        live,
        results
      } = listening(() => reachable ? json(record) : new Response("bad gateway", { status: 502 }));
      const sending = client.send("save it");

      live.push(recordedTurn.frames[0], { type: "step_start" }, inputOf("c1"));
      await until(() => client.getState().messages.length === 2);
      live.close();
      await sending;
      expect(results).toEqual([]);
      reachable = true;
      await client.openSession(SESSION);

      expect(toldOf(results)).toEqual([["c1", "output_available"]]);
    });
  });

  it("decodes a character split across network chunks", async () => {
    const encoder = new TextEncoder();
    const bytes = encoder.encode([
      {
        type: "turn_start",
        session_id: "s1",
        message_id: "m1",
        position: 0
      },
      { type: "step_start" },
      { type: "text_start", id: "t1" },
      {
        type: "text_delta",
        id: "t1",
        delta: "你好"
      },
      { type: "text_end", id: "t1" },
      { type: "step_end" },
      { type: "finish", reason: "stop" }
    ].map(frame => `data: ${JSON.stringify(frame)}\n\n`).join(""));
    // Cut inside the first CJK character's three UTF-8 bytes.
    const cut = bytes.indexOf(0xE4) + 1;
    const body = new ReadableStream<Uint8Array>({
      start: controller => {
        controller.enqueue(bytes.slice(0, cut));
        controller.enqueue(bytes.slice(cut));
        controller.close();
      }
    });
    const { adapters } = wire(() => new Response(body, { status: 200, headers: PROTOCOL }));
    const client = createAssistantClient(adapters);

    await client.send("hi");

    expect(client.getState().messages.at(-1)).toEqual({
      role: "assistant",
      parts: [{ type: "step_start" }, { type: "text", text: "你好" }]
    });
  });

  it("warns once when the server speaks another protocol", async () => {
    const { adapters, notices } = wire(() => sse(recordedTurn.frames, { "x-drawboy-protocol": "5" }));
    const client = createAssistantClient(adapters);

    await client.send("one");
    await client.send("two");

    expect(notices.filter(notice => notice.code === "protocol_mismatch")).toHaveLength(1);
  });
});

function chatModels(calls: Call[]): Array<string | undefined> {
  return calls.filter(call => call.path === "/chat").map(call => (call.init.body as ChatRequest).model);
}

describe("model choice", () => {
  const PRO = "deepseek/deepseek-v4-pro";
  const FLASH = "deepseek/deepseek-v4-flash";
  const status = statusFixture as AssistantStatus;

  it("follows the default until the user picks, and falls back when the pick is gone", async () => {
    const { adapters } = wire(() => json(status));
    const client = createAssistantClient(adapters);

    expect(currentModel(client.getState())).toBeNull();

    await client.refreshStatus();
    expect(currentModel(client.getState())?.id).toBe(PRO);

    client.selectModel(FLASH);
    expect(currentModel(client.getState())?.label).toBe("Flash");

    client.selectModel("deepseek/deepseek-v3");
    expect(currentModel(client.getState())?.id).toBe(PRO);
  });

  it("sends the model the view shows, and a queued message keeps the one it was sent to", async () => {
    const { promise: gate, resolve: release } = Promise.withResolvers<undefined>();
    const { adapters, calls } = wire(async path => {
      if (path === "/status") {
        return json(status);
      }

      if (chatModels(calls).length === 1) {
        await gate;
      }

      return sse(recordedTurn.frames);
    });
    const client = createAssistantClient(adapters);

    await client.refreshStatus();
    client.selectModel(FLASH);

    const first = client.send("one");

    expect(await client.send("two")).toBe("queued");
    client.selectModel(null);
    release(undefined);
    await first;
    await until(() => chatModels(calls).length === 2 && client.getState().status === "idle");
    await client.send("three");

    expect(chatModels(calls)).toEqual([FLASH, FLASH, PRO]);
  });

  it("hands the message back and reads the status again when its model is no longer offered", async () => {
    const withdrawn: AssistantStatus = { ...status, models: status.models.slice(0, 1) };
    let statusReads = 0;
    const { adapters, notices } = wire(path => {
      if (path === "/status") {
        statusReads += 1;

        return json(statusReads === 1 ? status : withdrawn);
      }

      return json({ error: { code: "model_unavailable", message: `the model '${FLASH}' is not offered` } }, 409);
    });
    const client = createAssistantClient(adapters);

    await client.refreshStatus();
    client.selectModel(FLASH);

    expect(await client.send("hello")).toBe("rolled_back");
    expect(notices.map(notice => notice.code)).toEqual(["model_unavailable"]);
    expect(client.takeHandedBack().map(message => message.text)).toEqual(["hello"]);
    await until(() => client.getState().assistant?.models.length === 1);
    expect(currentModel(client.getState())?.id).toBe(PRO);
  });

  it("opens a conversation on the model it last ran on, while that one is offered", async () => {
    const { adapters } = wire(path => {
      if (path === "/status") {
        return json(status);
      }

      return json(path === "/sessions/retired"
        ? {
            ...sessionFixture,
            id: "retired",
            model: "deepseek/deepseek-v3"
          }
        : sessionFixture);
    });
    const client = createAssistantClient(adapters);

    await client.refreshStatus();
    await client.openSession("session-1");
    expect(sessionFixture.model).toBe(FLASH);
    expect(client.getState().model).toBe(FLASH);

    client.selectModel(PRO);
    await client.openSession("retired");
    expect(client.getState().model).toBe(PRO);

    client.newSession();
    expect(client.getState().model).toBe(PRO);
  });

  it("compacts for the model the next turn runs on", async () => {
    const { adapters, calls } = wire(path => {
      if (path === "/status") {
        return json(status);
      }

      return json(path.endsWith("/compact") ? compactionFixture : sessionFixture);
    });
    const client = createAssistantClient(adapters);
    const compactions = (): Call[] => calls.filter(call => call.path.endsWith("/compact"));

    await client.openSession("session-1");
    await client.compactSession();
    expect(compactions()[0]?.init.body).toBeUndefined();

    await client.refreshStatus();
    await client.compactSession();
    expect(compactions()[1]?.init.body).toEqual({ model: FLASH });
  });
});
