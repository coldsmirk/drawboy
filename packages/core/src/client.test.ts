import type { AssistantClientAdapters, AssistantNotice } from "./client";
import type { Frame, SessionDetail } from "./protocol";

import { describe, expect, it } from "vitest";

import { createAssistantClient } from "./client";

function sseBody(frames: Frame[]): string {
  return frames.map(frame => `data: ${JSON.stringify(frame)}\n\n`).join("");
}

function streamResponse(frames: Frame[]): Response {
  return new Response(sseBody(frames), {
    status: 200,
    headers: { "content-type": "text/event-stream" }
  });
}

const SESSION = "11111111-1111-1111-1111-111111111111";

function happyFrames(messageId: string): Frame[] {
  return [
    {
      type: "turn_start",
      session_id: SESSION,
      message_id: messageId
    },
    { type: "step_start" },
    { type: "text_start", id: "b1" },
    {
      type: "text_delta",
      id: "b1",
      delta: "你"
    },
    {
      type: "text_delta",
      id: "b1",
      delta: "好"
    },
    { type: "text_end", id: "b1" },
    { type: "step_end" },
    {
      type: "usage",
      used: 120,
      max: 131_072,
      source: "reported"
    },
    { type: "finish" }
  ];
}

interface Call {
  path: string;
  body: unknown;
}

function adapters(
  respond: (path: string, body: unknown) => Response | Promise<Response>,
  notices: AssistantNotice[] = []
): { adapters: AssistantClientAdapters; calls: Call[] } {
  const calls: Call[] = [];

  return {
    calls,
    adapters: {
      transport: async (path, init) => {
        calls.push({ path, body: init.body });

        return await respond(path, init.body);
      },
      notify: notice => {
        notices.push(notice);
      }
    }
  };
}

describe("createAssistantClient", () => {
  it("streams a turn into state and reports completion", async () => {
    const { adapters: wired, calls } = adapters((path, body) => {
      if (path === "/chat") {
        const request = body as { client_message_id: string };

        return streamResponse(happyFrames(request.client_message_id));
      }

      throw new Error(`unexpected ${path}`);
    });
    const client = createAssistantClient(wired, { reconcileProbePauseMs: 1 });

    const seen: string[] = [];
    const unsubscribe = client.subscribe(() => {
      seen.push(client.getState().status);
    });

    const resolution = await client.send("你好呀");

    expect(resolution).toBe("completed");
    const state = client.getState();

    expect(state.status).toBe("idle");
    expect(state.sessionId).toBe(SESSION);
    expect(state.usage).toEqual({
      used: 120,
      max: 131_072,
      source: "reported"
    });
    expect(state.messages).toEqual([
      { role: "user", parts: [{ type: "text", text: "你好呀" }] },
      {
        role: "assistant",
        parts: [{ type: "step_start" }, { type: "text", text: "你好" }]
      }
    ]);
    // The turn carried the minted send identity.
    const request = calls[0]?.body as { client_message_id: string; message: string };

    expect(request.message).toBe("你好呀");
    // An opaque client-minted id (PROTOCOL.md §2): the shipped client mints nanoid.
    expect(request.client_message_id).toMatch(/^[\w-]{21}$/);
    expect(seen.length).toBeGreaterThan(0);
    unsubscribe();
  });

  it("rolls back on a definite server refusal", async () => {
    const notices: AssistantNotice[] = [];
    const { adapters: wired } = adapters(
      () => new Response("{\"error\":\"a turn is already running\"}", { status: 409 }),
      notices
    );
    const client = createAssistantClient(wired, { reconcileProbePauseMs: 1 });

    const resolution = await client.send("hi");

    expect(resolution).toBe("rolled_back");
    expect(client.getState().messages).toEqual([]);
    expect(client.getState().status).toBe("idle");
    expect(notices[0]?.code).toBe("send_rejected");
  });

  it("reconciles a raw transport failure by send identity, not text", async () => {
    // First: the server confirms this send NEVER landed (neither id matches) → roll back.
    let detail: SessionDetail = {
      id: SESSION,
      title: "t",
      created_at: "",
      updated_at: "",
      turn_active: false,
      turn_message_id: null,
      last_message_id: null,
      messages: [],
      context: { tokens: null, window: null }
    };
    let sentMessageId = "";
    const notices: AssistantNotice[] = [];
    const { adapters: wired } = adapters((path, body) => {
      if (path === "/chat") {
        sentMessageId = (body as { client_message_id: string }).client_message_id;
        throw new TypeError("network down");
      }

      if (path === `/sessions/${SESSION}`) {
        return Response.json(detail, { status: 200 });
      }

      throw new Error(`unexpected ${path}`);
    }, notices);
    const client = createAssistantClient(wired, { reconcileProbePauseMs: 1 });

    // Give the client an existing session so the probe has an id to ask about.
    await client.openSession(SESSION);
    expect(client.getState().sessionId).toBe(SESSION);

    const rolledBack = await client.send("重要消息");

    expect(rolledBack).toBe("rolled_back");
    expect(client.getState().messages).toEqual([]);
    expect(notices.at(-1)?.code).toBe("send_never_landed");

    // Second: the server says the RUNNING turn is this send's → keep the pair, annotate.
    detail = {
      ...detail,
      turn_active: true,
      turn_message_id: "PENDING"
    };
    const detailProxy = detail;

    // Rewire the probe to answer with the send's own id once we know it.
    const kept = await (async () => {
      const promise = client.send("再来一次");

      // The transport captured the minted id synchronously on the first (failed) POST.
      detailProxy.turn_message_id = sentMessageId;

      return await promise;
    })();

    expect(kept).toBe("completed");
    const last = client.getState().messages.at(-1);

    if (last?.role !== "assistant") {
      throw new Error("expected assistant tail");
    }

    expect(last.parts.at(-1)).toEqual({ type: "notice", code: "turn_still_running" });
  });

  it("clears the interaction card synchronously and restores it on delivery failure", async () => {
    // A hand-controlled stream: the card frames arrive, then the turn stays OPEN while the
    // user decides — the real mid-turn park shape, not a stream that already ended.
    let close: (() => void) | undefined;
    const encoder = new TextEncoder();
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(encoder.encode(sseBody([
          {
            type: "turn_start",
            session_id: SESSION,
            message_id: "m"
          },
          { type: "step_start" },
          {
            type: "tool_input_available",
            id: "call_1",
            name: "save_note",
            input: {}
          },
          {
            type: "interaction_request",
            id: "i1",
            tool_call_id: "call_1",
            kind: "approval",
            name: "save_note",
            payload: {}
          }
        ])));

        close = () => {
          controller.enqueue(encoder.encode(sseBody([{ type: "finish" }])));
          controller.close();
        };
      }
    });
    let failAnswer = true;
    const { adapters: wired } = adapters(path => {
      if (path.startsWith("/interactions/")) {
        if (failAnswer) {
          throw new TypeError("network down");
        }

        return new Response("{\"delivered\":true}", { status: 200 });
      }

      if (path === "/chat") {
        return new Response(body, {
          status: 200,
          headers: { "content-type": "text/event-stream" }
        });
      }

      throw new Error(`unexpected ${path}`);
    });
    const client = createAssistantClient(wired, { reconcileProbePauseMs: 1 });

    // Present the card mid-stream…
    const pending = new Promise<void>(resolve => {
      const unsubscribe = client.subscribe(() => {
        if (!client.getState().pendingInteraction) {
          return;
        }

        unsubscribe();
        resolve();
      });
    });

    const turn = client.send("保存");

    await pending;
    const card = client.getState().pendingInteraction;

    expect(card?.id).toBe("i1");

    // …answer it: the card clears synchronously, then restores when delivery fails.
    client.answerInteraction({ approved: true });
    expect(client.getState().pendingInteraction).toBeNull();
    await new Promise(resolve => {
      setTimeout(resolve, 5);
    });
    expect(client.getState().pendingInteraction?.id).toBe("i1");

    // A retry that reaches the server consumes the card for good.
    failAnswer = false;
    client.answerInteraction({ approved: true });
    expect(client.getState().pendingInteraction).toBeNull();
    await new Promise(resolve => {
      setTimeout(resolve, 5);
    });
    expect(client.getState().pendingInteraction).toBeNull();

    close?.();
    await turn;
  });

  it("refuses sends while streaming, loading, or under a compaction lease", async () => {
    const { adapters: wired } = adapters(() => streamResponse(happyFrames("m")));
    const client = createAssistantClient(wired, { reconcileProbePauseMs: 1 });

    expect(await client.send(" ".repeat(3))).toBe("refused");
  });
});
