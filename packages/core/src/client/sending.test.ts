// Where a message's words are, at every moment: in the conversation, in the queue, in the draft, or
// still the caller's.

import type { AssistantClient, Draft } from "../client";
import type { Frame, SessionDetail } from "../protocol";

import { describe, expect, it } from "vitest";

import errorFixture from "../../../../protocol/fixtures/rest/error.json";
import messageFixture from "../../../../protocol/fixtures/rest/message.json";
import { canSend, draftObstacle, repeatableQuestion } from "../obstacle";
import { TransportError } from "../transport";
import {
  asks,
  chats,
  clientOf,
  controlledStream,
  FINISH,
  gatewayError,
  inputOf,
  json,
  messageIdOf,
  NEVER,
  notFound,
  READER,
  recordedTurn,
  recordOf,
  refusal,
  replied,
  resolves,
  SESSION,
  sse,
  STATUS,
  storedSession,
  TURN_START,
  until,
  userSaid,
  withStatus
} from "./testing";

const IMAGE = { media_type: "image/png", data: "iVBORw0KGgo=" };

function words(text: string): Draft {
  return { text, attachments: [] };
}

// A client whose request breaks off while the host is asked what the turn runs with: the message
// holds the conversation for two reads, then the hold ends so.
function held(outcome: "recorded" | "released" | "removed") {
  let reads = 0;
  const wired = clientOf(path => {
    if (path === "/chat") {
      throw new TypeError("network down");
    }

    if (path.includes("/messages/")) {
      return notFound();
    }

    reads += 1;

    const message = messageIdOf(wired.calls);

    if (reads < 3) {
      return json({ ...recordOf([], message), last_message_id: null });
    }

    if (outcome === "removed") {
      return notFound();
    }

    return json(outcome === "recorded" ? { ...recordOf([userSaid("hello")]), last_message_id: message } : { ...recordOf([]), last_message_id: null });
  }, {}, { reconcilePauseMs: 10 });

  return wired;
}

describe("send", () => {
  it("resolves as the message lands, its turn still running", async () => {
    const live = controlledStream();
    const { client } = clientOf(() => live.response);
    const sending = client.send("hello");

    expect(client.getState()).toMatchObject({ status: "sending", messages: [userSaid("hello")] });
    live.push(TURN_START);
    expect(await sending).toBe("sent");
    expect(client.getState().status).toBe("streaming");
    live.push(FINISH);
    await until(() => client.getState().status === "idle");
  });

  it("neither reads nor clears the draft", async () => {
    const { client, calls } = clientOf(() => sse(recordedTurn.frames));

    client.setDraft({ text: "half a thought", attachments: [IMAGE] });
    await client.send("hello");

    expect(chats(calls)[0]).toMatchObject({ message: "hello" });
    expect(chats(calls)[0]?.attachments).toBeUndefined();
    expect(client.getState().draft).toEqual({ text: "half a thought", attachments: [IMAGE] });
  });

  it("leaves with the caller what it cannot take", async () => {
    const { promise: loading } = Promise.withResolvers<Response>();
    const { client, calls } = clientOf(() => loading);

    expect(await client.send("  ")).toBe("refused");
    void client.openSession("elsewhere");
    expect(await client.send("hello")).toBe("refused");
    expect(client.getState().draft).toEqual(words(""));
    expect(chats(calls)).toEqual([]);
  });

  it("puts a refused message back in the draft, ahead of what is typed, and says why", async () => {
    const { promise: gate, resolve: answer } = Promise.withResolvers<undefined>();
    const { client, errors } = clientOf(async () => {
      await gate;

      return json(errorFixture, 404);
    });
    const sending = client.send("hello", { attachments: [IMAGE] });

    client.setDraft(words("and then"));
    answer(undefined);

    expect(await sending).toBe("failed");
    expect(client.getState()).toMatchObject({
      messages: [],
      sessionId: null,
      status: "idle",
      draft: { text: "hello\nand then", attachments: [IMAGE] },
      error: { code: "send_rejected" }
    });
    expect((errors[0]?.cause as TransportError).code).toBe(errorFixture.error.code);

    client.clearError();
    expect(client.getState().error).toBeNull();
  });

  it("carries a host's own refusal, and how long it asks to be left", async () => {
    const { client, errors } = clientOf(() => refusal(429, "quota_spent", { "retry-after": "30" }));

    expect(await client.send("hello")).toBe("failed");

    const cause = errors[0]?.cause as TransportError;

    expect(cause).toBeInstanceOf(TransportError);
    expect(cause).toMatchObject({
      status: 429,
      code: "quota_spent",
      message: "refused: quota_spent",
      retryAfter: 30
    });
  });

  it("takes drawboy's own 5xx for a refusal, and reads a gateway's back", async () => {
    const refused = clientOf(() => refusal(503, "storage_unavailable"));

    expect(await refused.client.send("hello")).toBe("failed");
    expect(refused.paths()).toEqual(["/chat"]);

    const behind = clientOf(path => path === "/chat"
      ? gatewayError()
      : json({ ...storedSession, last_message_id: messageIdOf(behind.calls) }));

    expect(await behind.client.send("hello")).toBe("sent");
    await until(() => behind.client.getState().status === "idle");
    expect(behind.client.getState().messages).toStrictEqual(storedSession.messages);
  });

  it.each([
    { read: "there is no such conversation", session: notFound },
    { read: "the record does not hold it", session: () => json({ ...storedSession, last_message_id: "another-tab" }) }
  ])("puts a message that never landed back in the draft where $read", async ({ session }) => {
    const { client, codes } = clientOf(path => {
      if (path === "/chat") {
        throw new TypeError("network down");
      }

      return path.includes("/messages/") ? notFound() : session();
    });

    expect(await client.send("hello")).toBe("failed");
    expect(client.getState().draft).toEqual(words("hello"));
    expect(codes()).toEqual(["send_never_landed"]);
    await until(() => client.getState().status === "idle");
    expect(client.getState().messages).not.toContainEqual(userSaid("hello"));
  });

  it("finds a message another tab's turn followed by its id", async () => {
    const {
      client,
      calls,
      codes,
      paths
    } = clientOf(path => {
      if (path === "/chat") {
        throw new TypeError("the response was lost");
      }

      return json(path.includes("/messages/") ? messageFixture : { ...storedSession, last_message_id: "another-tab" });
    });

    expect(await client.send("delete one record")).toBe("sent");
    expect(client.getState().draft).toEqual(words(""));
    expect(codes()).toEqual([]);
    expect(paths()).toContain(`/sessions/${storedSession.id}/messages/${messageIdOf(calls)}`);
  });

  // The request breaks off while the host is asked what the turn runs with: the message holds the
  // conversation, which says that its turn may start, not that it did.
  describe("whose request broke off while the host was asked", () => {
    it("waits for the record, and is sent once that holds it", async () => {
      const { client, codes } = held("recorded");
      const sending = client.send("hello");

      await until(() => client.getState().status === "observing");
      // Its words are in the conversation meanwhile, and nowhere else.
      expect(client.getState()).toMatchObject({ messages: [userSaid("hello")], draft: words("") });
      expect(await sending).toBe("sent");
      await until(() => client.getState().status === "idle");
      expect(client.getState().messages).toEqual([userSaid("hello")]);
      expect(codes()).toEqual([]);
    });

    it.each(["released", "removed"] as const)("goes back to the draft where the hold ends without it, the conversation %s", async outcome => {
      const { client, codes } = held(outcome);

      expect(await client.send("hello")).toBe("failed");
      await until(() => client.getState().status === "idle");
      expect(client.getState()).toMatchObject({ messages: [], draft: words("hello") });
      expect(codes()).toEqual(["send_never_landed"]);
    });
  });

  it("gives the words back where the turn had started and its record does not hold them", async () => {
    const live = controlledStream();
    const { client, codes } = clientOf(path => {
      if (path === "/chat") {
        return live.response;
      }

      return path.includes("/messages/") ? notFound() : json({ ...recordOf([]), last_message_id: null });
    });
    const sending = client.send("hello");

    live.push(TURN_START);
    expect(await sending).toBe("sent");
    live.close();
    await until(() => client.getState().status === "idle");

    expect(client.getState()).toMatchObject({ messages: [], draft: words("hello") });
    expect(codes()).toEqual(["send_never_landed"]);
  });

  it("keeps the words in the conversation where nobody can say what became of them", async () => {
    const { client } = clientOf(() => gatewayError());

    expect(await client.send("hello")).toBe("sent");
    expect(client.getState()).toMatchObject({ status: "idle", draft: words("") });
    expect(client.getState().messages).toEqual([
      userSaid("hello"),
      { role: "assistant", parts: [{ type: "notice", code: "outcome_unknown" }] }
    ]);
  });
});

describe("a view that is left", () => {
  it.each([
    {
      fate: "never landed",
      record: notFound,
      outcome: "failed",
      draft: "hello\nnext"
    },
    {
      fate: "landed",
      record: (message: string) => json({ ...recordOf([userSaid("hello")]), last_message_id: message }),
      outcome: "sent",
      draft: "next"
    }
  ] as const)("finds out that its message $fate", async ({
    record,
    outcome,
    draft
  }) => {
    const {
      client,
      calls,
      codes
    } = clientOf((path, init) => path === "/chat"
      ? new Promise((_resolve, reject) => {
          init.signal?.addEventListener("abort", () => {
            reject(new DOMException("aborted", "AbortError"));
          });
        })
      : record(messageIdOf(calls)));
    const sending = client.send("hello");

    client.setDraft(words("next"));
    client.newSession();

    expect(await sending).toBe(outcome);
    expect(client.getState()).toMatchObject({
      sessionId: null,
      messages: [],
      status: "idle",
      draft: words(draft)
    });
    expect(codes()).toEqual([]);
  });

  it("puts what was queued in it back in the draft, which it keeps", async () => {
    const live = controlledStream();
    const { client } = clientOf(path => path === "/chat" ? live.response : json(storedSession));

    void client.send("hello");
    live.push(TURN_START);
    await until(() => client.getState().status === "streaming");
    expect(await client.send("later")).toBe("queued");
    expect(await client.send("and later", { attachments: [IMAGE] })).toBe("queued");
    client.setDraft(words("typed"));

    client.newSession();
    expect(client.getState()).toMatchObject({ queue: [], draft: { text: "later\nand later\ntyped", attachments: [IMAGE] } });

    await client.openSession("session-1");
    expect(client.getState().draft.text).toBe("later\nand later\ntyped");
  });
});

describe("the queue", () => {
  it("sends each message as the turn before it ends", async () => {
    const live = controlledStream();
    const { client, calls } = clientOf(() => chats(calls).length === 1 ? live.response : sse(recordedTurn.frames));
    const first = client.send("one");

    expect(await client.send("two")).toBe("queued");
    expect(await client.send("three")).toBe("queued");
    expect(client.getState().queue.map(message => message.text)).toEqual(["two", "three"]);
    client.dequeue(client.getState().queue[1]!.id);
    live.push(TURN_START, FINISH);
    await first;
    await until(() => chats(calls).length === 2 && client.getState().status === "idle");

    expect(chats(calls).map(chat => chat.message)).toEqual(["one", "two"]);
    expect(client.getState().queue).toEqual([]);
  });

  it("puts a queued message the server refused in the draft", async () => {
    const {
      client,
      calls,
      codes
    } = clientOf(() => chats(calls).length === 1 ? sse(recordedTurn.frames) : json(errorFixture, 422));

    void client.send("first");
    expect(await client.send("second")).toBe("queued");
    await until(() => codes().length === 1 && client.getState().status === "idle");

    expect(client.getState().draft).toEqual(words("second"));
    expect(codes()).toEqual(["send_rejected"]);
  });
});

describe("submitDraft", () => {
  it("sends the draft with what the host gives the turn, and leaves it empty", async () => {
    const { client, calls } = clientOf(withStatus(() => sse(recordedTurn.frames)));

    client.selectModel(READER);
    client.setDraft({ text: "  what is this? ", attachments: [IMAGE] });
    expect(await client.submitDraft({ context: { page: "notes" } })).toBe("sent");

    expect(chats(calls)[0]).toMatchObject({
      message: "what is this?",
      attachments: [IMAGE],
      context: { page: "notes" }
    });
    expect(client.getState().draft).toEqual(words(""));
  });

  it("leaves in the draft what cannot be sent", async () => {
    const { client } = clientOf(() => NEVER);

    expect(await client.submitDraft()).toBe("refused");
    client.setDraft(words("hello"));
    void client.openSession("elsewhere");
    expect(await client.submitDraft()).toBe("refused");
    expect(client.getState().draft).toEqual(words("hello"));
  });
});

describe("what the server would refuse", () => {
  const limits = {
    ...STATUS.limits,
    max_message_chars: 10,
    max_attachments: 2
  };

  it("stays in the draft, though a stop withdrew more than one message carries", async () => {
    const live = controlledStream();
    const {
      client,
      calls,
      codes
    } = clientOf(withStatus(path => path.endsWith("/cancel") ? json({ status: "requested" }) : live.response, { ...STATUS, limits }));

    await client.refreshStatus();
    client.selectModel(READER);
    void client.send("go");
    live.push(TURN_START);
    await until(() => client.getState().status === "streaming");
    expect(await client.send("these", { attachments: [IMAGE, IMAGE] })).toBe("queued");
    client.setDraft({ text: "too", attachments: [IMAGE] });
    void client.cancel();
    live.push(FINISH);
    await until(() => client.getState().status === "idle");

    const draft = { text: "these\ntoo", attachments: [IMAGE, IMAGE, IMAGE] };

    expect(client.getState().draft).toEqual(draft);
    expect(draftObstacle(client.getState())).toEqual({
      code: "too_many_images",
      images: 3,
      max: 2
    });
    expect(await client.submitDraft()).toBe("refused");
    expect(client.getState().draft).toEqual(draft);
    expect(chats(calls)).toHaveLength(1);
    expect(codes()).toEqual([]);
  });

  it("stays the caller's", async () => {
    const { client, calls } = clientOf(withStatus(() => NEVER, { ...STATUS, limits }));

    await client.refreshStatus();
    expect(await client.send("far too many words")).toBe("refused");
    expect(await client.send("this", { attachments: [IMAGE] })).toBe("refused");
    expect(chats(calls)).toEqual([]);
    // The model a message names is the one it is judged by.
    void client.send("this", { attachments: [IMAGE], model: READER });
    expect(client.getState().status).toBe("sending");
  });

  it("is known before a draft goes, though nobody read the status", async () => {
    const { client, paths } = clientOf(withStatus(() => sse(recordedTurn.frames), { ...STATUS, limits }));

    client.setDraft(words("far too many words"));
    expect(await client.submitDraft()).toBe("refused");
    client.setDraft(words("few words"));
    expect(await client.submitDraft()).toBe("sent");
    expect(paths()).toEqual(["/status", "/chat"]);
  });

  it("leaves the draft, and says so, where the server does not say what it takes", async () => {
    const {
      client,
      calls,
      errors
    } = clientOf(() => gatewayError());

    client.setDraft(words("hello"));
    expect(await client.submitDraft()).toBe("refused");
    expect(client.getState()).toMatchObject({
      draft: words("hello"),
      status: "idle",
      error: { code: "send_rejected" }
    });
    expect(errors[0]?.cause).toBeInstanceOf(TransportError);
    expect(chats(calls)).toEqual([]);
  });
});

// A client whose status is answered when the test says, a turn of it streaming.
async function reading(opened: SessionDetail = recordOf([userSaid("another"), replied({ type: "text", text: "Yes." })], null, "other")) {
  const live = controlledStream();
  const { promise: gate, resolve: answer } = Promise.withResolvers<Response>();
  const wired = clientOf(path => {
    if (path === "/status") {
      return gate;
    }

    if (path.includes("/interactions/")) {
      return json({ delivery: "delivered" });
    }

    return path === "/chat" ? live.response : json(opened);
  });

  void wired.client.send("tidy up");
  live.push(TURN_START, { type: "step_start" }, inputOf("c1"));
  await until(() => wired.client.getState().status === "streaming");

  return {
    ...wired,
    live,
    answerStatus: () => {
      answer(json(STATUS));
    },
    answers: () => wired.paths().filter(path => path.includes("/interactions/"))
  };
}

// The status is unread: a submit waits for it, and what it finds then may not be what the user saw.
describe("what the user submits", () => {
  it("never declines an approval that arrived since", async () => {
    const {
      client,
      live,
      answers,
      answerStatus
    } = await reading();

    client.setDraft(words("Explain this error"));

    const submitting = client.submitDraft();

    live.push(asks("i1"));
    await until(() => client.getState().pendingInteraction !== null);
    answerStatus();

    expect(await submitting).toBe("refused");
    expect(answers()).toEqual([]);
    expect(client.getState()).toMatchObject({
      draft: words("Explain this error"),
      queue: [],
      pendingInteraction: { interaction: { id: "i1" } },
      answering: false
    });
  });

  it("answers the card it was for, and no other nor none", async () => {
    const {
      client,
      live,
      answers,
      answerStatus
    } = await reading();

    live.push(asks("i1"));
    await until(() => client.getState().pendingInteraction !== null);
    client.setDraft(words("call it Shopping"));

    const submitting = client.submitDraft();

    live.push(resolves("i1", { approved: true }), asks("i2"));
    await until(() => client.getState().pendingInteraction?.interaction.id === "i2");
    answerStatus();

    expect(await submitting).toBe("refused");
    expect(answers()).toEqual([]);
    expect(client.getState().draft).toEqual(words("call it Shopping"));

    // Submitted now, with the status read, it answers the one on view.
    expect(await client.submitDraft()).toBe("answered");
    expect(answers()).toEqual([`/sessions/${SESSION}/interactions/i2`]);
  });

  it("is still the message it was, though the turn it was to wait for ended", async () => {
    const {
      client,
      calls,
      live,
      answerStatus
    } = await reading();

    client.setDraft(words("and then"));

    const submitting = client.submitDraft();

    answerStatus();
    expect(await submitting).toBe("queued");
    live.push(FINISH);
    await until(() => chats(calls).length === 2);
    expect(chats(calls)[1]).toMatchObject({ session_id: SESSION, message: "and then" });
  });

  it.each([
    { left: "another is opened", leave: async (client: AssistantClient) => { await client.openSession("other"); } },
    { left: "a new one is begun", leave: (client: AssistantClient) => { client.newSession(); } }
  ])("never goes into another conversation where $left", async ({ leave }) => {
    const {
      client,
      calls,
      codes,
      answerStatus
    } = await reading();

    client.setDraft(words("for the first"));

    const submitting = client.submitDraft();

    await leave(client);
    answerStatus();
    expect(await submitting).toBe("refused");
    expect(client.getState()).toMatchObject({ status: "idle", draft: words("for the first") });
    expect(chats(calls)).toHaveLength(1);
    expect(codes()).toEqual([]);
  });

  it.each([
    { left: "another is opened", leave: async (client: AssistantClient) => { await client.openSession("other"); } },
    { left: "a new one is begun", leave: (client: AssistantClient) => { client.newSession(); } }
  ])("is never asked again of another conversation where $left", async ({ leave }) => {
    const {
      client,
      calls,
      live,
      answerStatus
    } = await reading();

    live.push(FINISH);
    await until(() => client.getState().status === "idle");

    const asking = client.askAgain();

    await leave(client);
    answerStatus();
    expect(await asking).toBe("refused");
    expect(chats(calls)).toHaveLength(1);
  });

  it("is refused while the assistant is off, by the status as it was read", async () => {
    const { client, calls } = clientOf(withStatus(() => NEVER, {
      ...STATUS,
      enabled: false,
      models: [],
      default_model: null
    }));

    client.setDraft(words("hello"));
    expect(await client.submitDraft()).toBe("refused");
    expect(canSend(client.getState())).toBe(false);
    expect(await client.send("hello")).toBe("refused");
    expect(client.getState()).toMatchObject({ draft: words("hello"), error: null });
    expect(chats(calls)).toEqual([]);
  });
});

describe("askAgain", () => {
  it("refuses a question with images once a model that reads none is picked", async () => {
    const { client, calls } = clientOf(withStatus(() => sse(recordedTurn.frames)));

    client.selectModel(READER);
    await client.send("what is this?", { attachments: [IMAGE] });
    await until(() => client.getState().status === "idle");
    await client.refreshStatus();
    expect(repeatableQuestion(client.getState())).toEqual({ text: "what is this?", attachments: [IMAGE] });

    client.selectModel(null);
    expect(repeatableQuestion(client.getState())).toBeNull();
    expect(await client.askAgain()).toBe("refused");
    expect(chats(calls)).toHaveLength(1);
  });

  it("asks the latest question again, its images with it, under the record of the first", async () => {
    const failed: Frame[] = [
      TURN_START,
      {
        type: "error",
        code: "overloaded",
        message: "busy"
      },
      { type: "finish", reason: "error" }
    ];
    const { client, calls } = clientOf(withStatus(() => sse(failed)));

    expect(await client.askAgain()).toBe("refused");
    await client.send("what is this?", { attachments: [IMAGE] });
    await until(() => client.getState().status === "idle");
    expect(await client.askAgain({ context: { page: "notes" }, model: READER })).toBe("sent");
    await until(() => client.getState().status === "idle");

    const [first, second] = chats(calls);

    expect(second).toMatchObject({
      session_id: SESSION,
      message: "what is this?",
      attachments: [IMAGE],
      context: { page: "notes" },
      model: READER
    });
    expect(second?.message_id).not.toBe(first?.message_id);
    expect(client.getState().messages.map(message => message.role)).toEqual(["user", "assistant", "user", "assistant"]);
    expect(client.getState().messages[2]).toEqual(client.getState().messages[0]);
  });
});
