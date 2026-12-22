// The client against the server's recorded payloads: a turn streamed, read back, watched; what the
// host is told; the models.

import type { FrameLogEntry } from "../client";
import type { AssistantStatus, Frame } from "../protocol";
import type { Call } from "./testing";

import { afterEach, describe, expect, it, vi } from "vitest";

import compactionFixture from "../../../../protocol/fixtures/rest/compaction.json";
import sessionFixture from "../../../../protocol/fixtures/rest/session.json";
import sessionsFixture from "../../../../protocol/fixtures/rest/sessions.json";
import statusFixture from "../../../../protocol/fixtures/rest/status.json";
import { currentModel } from "../client";
import { PROTOCOL_HEADER } from "../protocol";
import { TransportError } from "../transport";
import {
  chats,
  clientOf,
  controlledStream,
  FINISH,
  inputOf,
  json,
  messageIdOf,
  NEVER,
  recordedTurn,
  recordOf,
  refusal,
  sse,
  storedSession,
  TURN_START,
  until,
  userSaid

} from "./testing";
import { toolPartOf } from "./tool-part";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("a turn", () => {
  it("streams into exactly the server's messages", async () => {
    const { client, calls } = clientOf(() => sse(recordedTurn.frames));
    const user = recordedTurn.messages[0] as { parts: Array<{ text: string }> };

    expect(await client.send(user.parts[0]?.text ?? "")).toBe("sent");
    await until(() => client.getState().status === "idle");

    const state = client.getState();

    expect(state.messages).toStrictEqual(recordedTurn.messages);
    expect(state.sessionId).toBe("11111111-1111-1111-1111-111111111111");
    expect(state.usage?.source).toBe("reported");

    // A new conversation's id and the message's id are the client's own.
    const [body] = chats(calls);

    expect(body?.session_id).toBeTypeOf("string");
    expect(body?.message_id).toBeTypeOf("string");
  });

  it("changes the state once a frame, whatever that frame changes", async () => {
    const { client } = clientOf(() => sse([TURN_START, { type: "compaction_start" }, FINISH]));
    let changes = 0;

    client.subscribe(() => {
      changes += 1;
    });
    await client.send("hello");
    await until(() => client.getState().status === "idle");

    // As it is sent, each of the three frames, and as it ends.
    expect(changes).toBe(5);
  });

  it("logs every frame it applies, and how each stream ended", async () => {
    const started = recordedTurn.frames.slice(0, 5);
    const { client, calls } = clientOf(path => {
      if (path !== "/chat") {
        return json({ ...storedSession, last_message_id: chats(calls).at(-1)?.message_id });
      }

      return sse(chats(calls).length === 2 ? started : recordedTurn.frames);
    });
    const log: FrameLogEntry[] = [];
    const unsubscribe = client.subscribeFrames(entry => {
      log.push(entry);
    });

    const say = async (text: string) => {
      await client.send(text);
      await until(() => client.getState().status === "idle");
    };

    await say("hello");
    await say("again");
    unsubscribe();
    await say("unheard");

    expect(log.map(entry => entry.kind === "frame" ? entry.frame.type : `end:${entry.finished}`)).toStrictEqual([
      ...recordedTurn.frames.map(frame => frame.type),
      "end:true",
      ...started.map(frame => frame.type),
      "end:false"
    ]);
  });

  it("is watched where it runs on after its stream broke, then shown as recorded", async () => {
    const changed: string[] = [];
    let active = true;
    const { client, calls } = clientOf(path => path === "/chat"
      ? sse(recordedTurn.frames.slice(0, 5))
      : json({
          ...storedSession,
          turn_active: active,
          turn_message_id: active ? messageIdOf(calls) : null,
          last_message_id: messageIdOf(calls)
        }), {
      onSessionChanged: id => {
        changed.push(id);
      }
    });

    expect(await client.send("hello")).toBe("sent");
    await until(() => client.getState().status === "observing");
    // While the server runs it, the view keeps what it streamed.
    expect(client.getState().messages.length).toBeGreaterThan(1);
    expect(client.getState().messages[0]).toEqual(userSaid("hello"));
    expect(changed).toEqual([]);
    active = false;
    await until(() => client.getState().status === "idle");
    expect(client.getState().messages).toStrictEqual(storedSession.messages);
    expect(changed).toEqual([TURN_START.session_id]);
  });

  it("decodes a character split across network chunks", async () => {
    const encoder = new TextEncoder();
    const bytes = encoder.encode([
      TURN_START,
      { type: "step_start" },
      { type: "text_start", id: "t1" },
      {
        type: "text_delta",
        id: "t1",
        delta: "你好"
      },
      { type: "text_end", id: "t1" },
      { type: "step_end" },
      FINISH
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
    const { client } = clientOf(() => new Response(body));

    await client.send("hi");
    await until(() => client.getState().status === "idle");

    expect(client.getState().messages.at(-1)).toEqual({
      role: "assistant",
      parts: [{ type: "step_start" }, { type: "text", text: "你好" }]
    });
  });
});

describe("the reads", () => {
  it("take sessions, status, and a stored session as the server writes them", async () => {
    const { client, paths } = clientOf(path => json(path.startsWith("/sessions?")
      ? sessionsFixture
      : path === "/status" ? statusFixture : sessionFixture));
    const page = await client.fetchSessions("cursor-1", 20);

    expect(paths()).toEqual(["/sessions?cursor=cursor-1&limit=20"]);
    expect(page.sessions[0]?.title).toBe(sessionsFixture.sessions[0]?.title);
    expect(page.next_cursor).toBeNull();

    const status = await client.refreshStatus();

    expect(status?.limits.max_answer_bytes).toBe(statusFixture.limits.max_answer_bytes);
    expect(client.getState().assistant).toEqual(statusFixture);

    await client.openSession("session-1");
    expect(client.getState()).toMatchObject({
      sessionId: "session-1",
      messages: storedSession.messages,
      usage: {
        used: sessionFixture.context.tokens,
        max: sessionFixture.context.window,
        source: sessionFixture.context.source
      },
      status: "idle"
    });
    await expect(client.readSession("session-1")).resolves.toStrictEqual(storedSession);
  });
});

function bug(): never {
  throw new Error("host bug");
}

describe("the host", () => {
  it("is handed every 401 instead of an error raised", async () => {
    const unauthorized: TransportError[] = [];
    const { client, codes } = clientOf(() => refusal(401, "unauthenticated"), {
      onUnauthorized: error => {
        unauthorized.push(error);
      }
    });

    expect(await client.send("hello")).toBe("failed");
    await expect(client.fetchSessions()).rejects.toBeInstanceOf(TransportError);
    expect(await client.refreshStatus()).toBeNull();

    expect(unauthorized.map(error => error.code)).toEqual(["unauthenticated", "unauthenticated", "unauthenticated"]);
    expect(codes()).toEqual([]);
  });

  it("keeps what its callbacks throw", async () => {
    const reported = vi.fn<(error: unknown) => void>();

    vi.stubGlobal("reportError", reported);

    const preview: Frame = {
      type: "data",
      tool_call_id: "c1",
      data_type: "note.preview",
      payload: 7
    };
    const onData = vi.fn(bug);
    const { client } = clientOf(() => sse([TURN_START, preview, FINISH]), { onData, onSessionChanged: bug });

    expect(await client.send("hello")).toBe("sent");
    await until(() => client.getState().status === "idle");
    expect(onData).toHaveBeenCalledExactlyOnceWith(preview);
    await until(() => reported.mock.calls.length === 2);
  });

  it("finds in the state what it is told of", async () => {
    const preview: Frame = {
      type: "data",
      tool_call_id: "c1",
      data_type: "note.preview",
      payload: 7
    };
    const found: unknown[] = [];
    const { client } = clientOf(() => sse([
      TURN_START,
      { type: "step_start" },
      inputOf("c1"),
      preview,
      {
        type: "tool_output_available",
        tool_call_id: "c1",
        name: "save_note",
        output: 1
      },
      FINISH
    ]), {
      onData: part => {
        const message = client.getState().messages.at(-1);

        found.push([part.payload, message?.role === "assistant" ? message.parts.at(-1) : undefined]);
      },
      onToolResult: call => {
        found.push([call.state, toolPartOf(client.getState().messages, "c1")?.state]);
      }
    });

    await client.send("hello");
    await until(() => client.getState().status === "idle");
    expect(found).toEqual([[7, preview], ["output_available", "output_available"]]);
  });

  it("may take over an error the state holds, and leave another to whoever draws it", async () => {
    const held: unknown[] = [];
    let code = "quota_spent";
    const { client } = clientOf(() => refusal(429, code), {
      onError: error => {
        held.push(client.getState().error === error);

        if ((error.cause as TransportError).code === "quota_spent") {
          client.clearError();
        }
      }
    });

    await client.send("hello");
    expect(client.getState().error).toBeNull();
    code = "closed";
    await client.send("hello");
    expect(client.getState().error).toMatchObject({ code: "send_rejected", cause: { code: "closed" } });
    expect(held).toEqual([true, true]);
  });

  it("is warned once of a server that speaks another protocol", async () => {
    const { client, codes } = clientOf(() => sse(recordedTurn.frames, { [PROTOCOL_HEADER]: "4" }));

    for (const text of ["one", "two"]) {
      await client.send(text);
      await until(() => client.getState().status === "idle");
    }

    expect(codes()).toEqual(["protocol_mismatch"]);
  });
});

function compactions(calls: Call[]): unknown[] {
  return calls.filter(call => call.path.endsWith("/compact")).map(call => call.init.body);
}

describe("compactSession", () => {
  it("shows the fold's seam and its estimate", async () => {
    const { client, calls } = clientOf(path => json(path.endsWith("/compact") ? compactionFixture : sessionFixture));

    expect(await client.compactSession()).toBe("unchanged");
    await client.openSession("session-1");
    expect(await client.compactSession({ context: { page: "notes" } })).toBe("compacted");

    expect(compactions(calls)).toEqual([{ context: { page: "notes" } }]);
    expect(client.getState().messages.at(-1)).toEqual({
      role: "compaction",
      mode: compactionFixture.mode,
      memo: compactionFixture.memo
    });
    expect(client.getState()).toMatchObject({ usage: { source: "estimated" }, compactingSession: null });
  });

  it.each([
    {
      name: "nothing to fold",
      respond: () => json({
        ...compactionFixture,
        compacted: false,
        mode: null,
        memo: null
      }),
      outcome: "unchanged",
      raised: []
    },
    {
      name: "a turn in its way",
      respond: () => refusal(409, "session_busy"),
      outcome: "busy",
      raised: ["compact_failed"]
    },
    {
      name: "a server that is down",
      respond: () => refusal(503, "storage_unavailable"),
      outcome: "failed",
      raised: ["compact_failed"]
    }
  ])("says that it met $name", async ({
    respond,
    outcome,
    raised
  }) => {
    const { client, codes } = clientOf(path => path.endsWith("/compact") ? respond() : json(sessionFixture));

    await client.openSession("session-1");
    expect(await client.compactSession()).toBe(outcome);
    expect(codes()).toEqual(raised);
    expect(client.getState().messages).toStrictEqual(storedSession.messages);
  });

  it("holds the conversation it folds, which takes no message meanwhile", async () => {
    const { client } = clientOf(path => path.endsWith("/compact") ? NEVER : json(sessionFixture));

    await client.openSession("session-1");
    void client.compactSession();
    expect(await client.send("hello")).toBe("refused");
    expect(await client.compactSession()).toBe("busy");
  });

  it("reads the fold from the server where the view was left and opened again before its answer", async () => {
    const { promise: gate, resolve: answer } = Promise.withResolvers<undefined>();
    const folded = recordOf([
      ...storedSession.messages,
      {
        role: "compaction",
        mode: "summary",
        memo: compactionFixture.memo
      }
    ], null, "session-1");
    const { client, calls } = clientOf(async path => {
      if (path.endsWith("/compact")) {
        await gate;

        return json(compactionFixture);
      }

      if (path === "/sessions/other") {
        return json(recordOf([], null, "other"));
      }

      return json(compactions(calls).length > 0 ? folded : sessionFixture);
    });
    const seams = (): number => client.getState().messages.filter(message => message.role === "compaction").length;

    await client.openSession("session-1");

    const compacting = client.compactSession();

    // Away and back while the fold is saved: the view opened again already reads it.
    await client.openSession("other");
    await client.openSession("session-1");
    expect(seams()).toBe(1);
    answer(undefined);
    expect(await compacting).toBe("compacted");
    expect(seams()).toBe(1);
  });
});

describe("the model", () => {
  const PRO = "deepseek/deepseek-v4-pro";
  const FLASH = "deepseek/deepseek-v4-flash";
  const status = statusFixture as unknown as AssistantStatus;

  it("follows the default until the user picks, and falls back when the pick is gone", async () => {
    const { client } = clientOf(() => json(status));

    expect(currentModel(client.getState())).toBeNull();

    await client.refreshStatus();
    expect(currentModel(client.getState())?.id).toBe(PRO);

    client.selectModel(FLASH);
    expect(currentModel(client.getState())?.label).toBe("Flash");

    client.selectModel("deepseek/deepseek-v3");
    expect(currentModel(client.getState())?.id).toBe(PRO);
  });

  it("is the one the view shows as a message is sent, which a queued message keeps", async () => {
    const live = controlledStream();
    const { client, calls } = clientOf(path => {
      if (path === "/status") {
        return json(status);
      }

      return chats(calls).length === 1 ? live.response : sse(recordedTurn.frames);
    });

    await client.refreshStatus();
    client.selectModel(FLASH);
    live.push(TURN_START);
    await client.send("one");
    expect(await client.send("two")).toBe("queued");
    client.selectModel(null);
    live.push(FINISH);
    await until(() => chats(calls).length === 2 && client.getState().status === "idle");
    await client.send("three");

    expect(chats(calls).map(chat => chat.model)).toEqual([FLASH, FLASH, PRO]);
  });

  it("is read again where the one asked for is no longer offered", async () => {
    let statusReads = 0;
    const { client, codes } = clientOf(path => {
      if (path === "/status") {
        statusReads += 1;

        return json(statusReads === 1 ? status : { ...status, models: status.models.slice(0, 1) });
      }

      return refusal(409, "model_unavailable");
    });

    await client.refreshStatus();
    client.selectModel(FLASH);

    expect(await client.send("hello")).toBe("failed");
    expect(codes()).toEqual(["model_unavailable"]);
    await until(() => client.getState().assistant?.models.length === 1);
    expect(currentModel(client.getState())?.id).toBe(PRO);
  });

  it("is the one an opened conversation last ran on, while that one is offered", async () => {
    const { client } = clientOf(path => {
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

    await client.refreshStatus();
    await client.openSession("session-1");
    expect(client.getState().model).toBe(FLASH);

    client.selectModel(PRO);
    await client.openSession("retired");
    expect(client.getState().model).toBe(PRO);

    client.newSession();
    expect(client.getState().model).toBe(PRO);
  });

  it("is what a fold is sized for", async () => {
    const { client, calls } = clientOf(path => {
      if (path === "/status") {
        return json(status);
      }

      return json(path.endsWith("/compact") ? compactionFixture : sessionFixture);
    });

    await client.refreshStatus();
    await client.openSession("session-1");
    await client.compactSession();
    expect(calls.at(-1)?.init.body).toEqual({ model: FLASH });
  });
});
