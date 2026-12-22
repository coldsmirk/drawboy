// The last conversation asked for is the one that stands, and a watch ends with the view it was
// begun in.

import { afterEach, describe, expect, it, vi } from "vitest";

import {
  asks,
  chats,
  clientOf,
  controlledStream,
  FINISH,
  inputOf,
  json,
  notFound,
  recordedTurn,
  recordOf,
  refusal,
  SESSION,
  sse,
  storedSession,
  TURN_START,
  until,
  userSaid
} from "./testing";

afterEach(() => {
  vi.useRealTimers();
});

function gate() {
  return Promise.withResolvers<undefined>();
}

// A on view, its turn running, a message queued behind it; then B, slow to load, is asked for.
async function between() {
  const live = controlledStream();
  const slow = gate();
  const wired = clientOf(async path => {
    if (path === "/chat") {
      return chats(wired.calls).length === 1 ? live.response : sse(recordedTurn.frames);
    }

    await slow.promise;

    return json(recordOf([userSaid("of b")], null, "b"));
  });

  void wired.client.send("save it");
  live.push(TURN_START);
  await until(() => wired.client.getState().status === "streaming");
  expect(await wired.client.send("behind it")).toBe("queued");

  const opening = wired.client.openSession("b");

  expect(wired.client.getState().loadingSession).toBe(true);

  return {
    ...wired,
    live,
    slow,
    opening
  };
}

describe("openSession", () => {
  it("resolves as the conversation is on view, its turn running or not", async () => {
    let active = true;
    const { client, calls } = clientOf(path => path === "/chat"
      ? sse(recordedTurn.frames)
      : json({
          ...storedSession,
          turn_active: active,
          turn_message_id: active ? "elsewhere" : null
        }));

    expect(await client.openSession("session-1")).toBe("opened");
    expect(client.getState()).toMatchObject({
      sessionId: "session-1",
      status: "observing",
      loadingSession: false,
      messages: storedSession.messages
    });

    // What is sent meanwhile goes out as the watched turn ends.
    expect(await client.send("after it")).toBe("queued");
    active = false;
    await until(() => chats(calls).length === 1 && client.getState().status === "idle");
  });

  it("is superseded by a later one", async () => {
    const slow = gate();
    const { client } = clientOf(async path => {
      if (path === "/sessions/b") {
        await slow.promise;
      }

      return json(recordOf([userSaid(path)], null, path.split("/").at(-1)));
    });
    const first = client.openSession("b");

    expect(await client.openSession("c")).toBe("opened");
    slow.resolve(undefined);
    expect(await first).toBe("superseded");
    expect(client.getState().sessionId).toBe("c");
  });

  it.each([
    {
      name: "gone",
      respond: notFound,
      outcome: "not_found"
    },
    {
      name: "unreadable now",
      respond: () => refusal(503, "storage_unavailable"),
      outcome: "failed"
    }
  ] as const)("keeps the live view, its stream and its card, where the other is $name", async ({ respond, outcome }) => {
    const live = controlledStream();
    const { client, codes } = clientOf(path => path === "/chat" ? live.response : respond());

    void client.send("save it");
    live.push(TURN_START, inputOf("c1"), asks("i1"));
    await until(() => client.getState().pendingInteraction !== null);

    expect(await client.openSession("elsewhere")).toBe(outcome);
    expect(codes()).toEqual(["session_load_failed"]);
    expect(client.getState()).toMatchObject({
      loadingSession: false,
      sessionId: SESSION,
      status: "streaming",
      pendingInteraction: { interaction: { id: "i1" } }
    });
    // The stream still runs: its frames still land.
    live.push(FINISH);
    await until(() => client.getState().status === "idle");
  });

  describe("of the conversation on view", () => {
    it("calls off another that is loading, while its own turn runs", async () => {
      const {
        client,
        calls,
        live,
        slow,
        opening
      } = await between();

      expect(await client.openSession(SESSION)).toBe("opened");
      expect(client.getState()).toMatchObject({
        sessionId: SESSION,
        status: "streaming",
        loadingSession: false
      });
      slow.resolve(undefined);
      expect(await opening).toBe("superseded");
      expect(client.getState().sessionId).toBe(SESSION);

      live.push(FINISH);
      await until(() => chats(calls).length === 2 && client.getState().status === "idle");
      expect(chats(calls)[1]?.message).toBe("behind it");
    });

    it("calls off another that is loading, its own turn over, and sends what waited", async () => {
      const {
        client,
        calls,
        live,
        slow,
        opening
      } = await between();

      live.push(FINISH);
      await until(() => client.getState().status === "idle");
      // What waits is held while the other loads.
      expect(client.getState().queue).toHaveLength(1);

      expect(await client.openSession(SESSION)).toBe("opened");
      await until(() => chats(calls).length === 2 && client.getState().status === "idle");
      expect(chats(calls)[1]?.message).toBe("behind it");
      slow.resolve(undefined);
      expect(await opening).toBe("superseded");
      expect(client.getState().sessionId).toBe(SESSION);
    });

    it("reads it again where no turn of it runs", async () => {
      const { client, paths } = clientOf(() => json(storedSession));

      await client.openSession("session-1");
      await client.openSession("session-1");
      expect(paths()).toEqual(["/sessions/session-1", "/sessions/session-1"]);
    });
  });
});

describe("a watch", () => {
  it("ends with its view, and takes nothing of the next one's", async () => {
    vi.useFakeTimers();

    let active = true;
    const { client, calls } = clientOf(path => {
      if (path.endsWith("/cancel")) {
        active = false;

        return json({ status: "requested" });
      }

      return json(recordOf([userSaid(path)], active ? `turn of ${path}` : null, path.split("/").at(-1)));
    }, {}, { reconcilePauseMs: 1000 });

    await client.openSession("a");
    await vi.advanceTimersByTimeAsync(500);
    await client.openSession("b");
    expect(client.getState().status).toBe("observing");
    // The first watch's pause would have ended by now, and the second's runs still.
    await vi.advanceTimersByTimeAsync(700);

    const reads = calls.length;

    await client.cancel();
    await vi.advanceTimersByTimeAsync(0);
    // The stop reads the end at once, and no read of the first conversation stands among them.
    expect(calls.slice(reads).map(call => call.path)).toEqual(["/sessions/b/cancel", "/sessions/b"]);
    expect(client.getState()).toMatchObject({ status: "idle", cancelling: false });
    expect(vi.getTimerCount()).toBe(0);
  });

  it("shows the conversation as another turn follows the one it waited for", async () => {
    const live = controlledStream();
    let reads = 0;
    const { client } = clientOf(path => {
      if (path === "/chat") {
        return live.response;
      }

      if (path.includes("/messages/")) {
        return json({ position: 0 });
      }

      reads += 1;

      return json(recordOf([userSaid("save it"), userSaid("another tab's")], reads < 3 ? "another" : null));
    }, {}, { reconcilePauseMs: 5 });

    void client.send("save it");
    live.push(TURN_START);
    await until(() => client.getState().status === "streaming");
    live.close();
    await until(() => client.getState().status === "observing");
    expect(client.getState().messages).toEqual([userSaid("save it"), userSaid("another tab's")]);
    await until(() => client.getState().status === "idle");
  });
});

describe("deleteSession", () => {
  it.each([
    {
      name: "deleted",
      respond: () => new Response(null, { status: 204 }),
      outcome: "deleted"
    },
    {
      name: "already gone",
      respond: notFound,
      outcome: "deleted"
    },
    {
      name: "busy",
      respond: () => refusal(409, "session_busy"),
      outcome: "busy"
    },
    {
      name: "beyond reach",
      respond: () => refusal(503, "storage_unavailable"),
      outcome: "failed"
    }
  ] as const)("says that it is $name", async ({ respond, outcome }) => {
    const changed: string[] = [];
    const { client, codes } = clientOf((_path, init) => init.method === "DELETE" ? respond() : json(storedSession), {
      onSessionChanged: id => {
        changed.push(id);
      }
    });

    await client.openSession("session-1");
    expect(await client.deleteSession("session-1")).toBe(outcome);

    const isGone = outcome === "deleted";

    expect(client.getState().sessionId).toBe(isGone ? null : "session-1");
    expect(changed).toEqual(isGone ? ["session-1"] : []);
    expect(codes()).toEqual(isGone ? [] : ["delete_failed"]);
  });
});
