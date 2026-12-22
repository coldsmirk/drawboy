// A stop, wherever the turn it is for has come to.

import type { Frame } from "../protocol";

import { expect, it } from "vitest";

import cancelFixture from "../../../../protocol/fixtures/rest/cancel.json";
import {
  clientOf,
  controlledStream,
  hanging,
  json,
  messageIdOf,
  notFound,
  recordOf,
  refusal,
  SESSION,
  storedSession,
  TURN_START,
  until,
  userSaid
} from "./testing";

const CANCELLED: Frame[] = [{ type: "abort", reason: "cancelled" }, { type: "finish", reason: "aborted" }];

it("stops a started turn by the message that started it, and puts what was queued in the draft", async () => {
  const live = controlledStream();
  const {
    client,
    calls,
    paths
  } = clientOf(path => {
    if (path.endsWith("/cancel")) {
      live.push(...CANCELLED);

      return json({ status: "requested" });
    }

    return live.response;
  });

  live.push(TURN_START);
  await client.send("hello");
  expect(await client.send("later")).toBe("queued");
  await client.cancel();
  await until(() => client.getState().status === "idle");

  expect(client.getState()).toMatchObject({
    queue: [],
    draft: { text: "later" },
    cancelling: false
  });
  expect(paths()).toEqual(["/chat", `/sessions/${SESSION}/cancel`]);
  expect(calls[1]?.init.body).toEqual({ message_id: messageIdOf(calls) });
  expect(client.getState().messages.at(-1)).toEqual({ role: "assistant", parts: [{ type: "notice", code: "cancelled" }] });
});

it("stops a send while the host is still asked what its turn runs with, and gives it back quietly", async () => {
  const { promise: refused, resolve: refuse } = Promise.withResolvers<Response>();
  const {
    client,
    codes,
    paths
  } = clientOf(path => {
    if (path === "/chat") {
      return refused;
    }

    refuse(refusal(409, "cancelled"));

    return json({ status: "requested" });
  });
  const sending = client.send("hello");

  await client.cancel();
  expect(await sending).toBe("failed");
  expect(paths()).toHaveLength(2);
  expect(client.getState()).toMatchObject({
    status: "idle",
    messages: [],
    draft: { text: "hello" },
    cancelling: false
  });
  expect(codes()).toEqual([]);
});

it.each([
  { name: "has not reached the server", early: () => json({ status: "idle" }) },
  { name: "names a conversation the server does not have yet", early: notFound }
])("asks again as the turn starts, where the send $name", async ({ early }) => {
  const live = controlledStream();
  let stops = 0;
  const { client, calls } = clientOf(path => {
    if (path === "/chat") {
      return live.response;
    }

    stops += 1;

    if (stops === 1) {
      return early();
    }

    live.push(...CANCELLED);

    return json({ status: "requested" });
  });
  const sending = client.send("hello");

  await client.cancel();
  expect(client.getState()).toMatchObject({ status: "sending", cancelling: true });
  live.push(TURN_START);
  expect(await sending).toBe("sent");
  await until(() => client.getState().status === "idle");

  expect(calls.at(-1)).toMatchObject({ path: `/sessions/${SESSION}/cancel`, init: { body: { message_id: messageIdOf(calls) } } });
  expect(stops).toBe(2);
  expect(client.getState().cancelling).toBe(false);
});

it("asks again where the turn started while the first asking was on its way", async () => {
  const live = controlledStream();
  let stops = 0;
  const { client } = clientOf(async path => {
    if (path === "/chat") {
      return live.response;
    }

    stops += 1;

    if (stops === 1) {
      live.push(TURN_START);
      await until(() => client.getState().status === "streaming");

      return json({ status: "idle" });
    }

    live.push(...CANCELLED);

    return json({ status: "requested" });
  });

  void client.send("hello");
  await client.cancel();
  await until(() => client.getState().status === "idle");
  expect(stops).toBe(2);
});

it("drops a stopped send the server stays silent on, and gives it back quietly", async () => {
  const { client, codes } = clientOf((path, init) => path === "/chat" ? hanging(init) : notFound(), {}, { reconcilePauseMs: 0, cancelGraceMs: 0 });
  const sending = client.send("hello");

  await client.cancel();
  expect(await sending).toBe("failed");
  expect(client.getState()).toMatchObject({
    messages: [],
    draft: { text: "hello" },
    status: "idle"
  });
  expect(codes()).toEqual([]);
});

it("stops the turn a dropped request had started after all", async () => {
  let stops = 0;
  const { client, calls } = clientOf((path, init) => {
    if (path === "/chat") {
      return hanging(init);
    }

    if (path.endsWith("/cancel")) {
      stops += 1;

      return json({ status: stops === 1 ? "idle" : "requested" });
    }

    return json(stops < 2 ? recordOf([userSaid("hello")], messageIdOf(calls)) : { ...storedSession, last_message_id: messageIdOf(calls) });
  }, {}, { reconcilePauseMs: 0, cancelGraceMs: 0 });
  const sending = client.send("hello");

  await client.cancel();
  expect(await sending).toBe("sent");
  await until(() => client.getState().status === "idle");
  expect(stops).toBe(2);
  expect(client.getState()).toMatchObject({ cancelling: false, messages: storedSession.messages });
});

it("stops a watched turn by its id, reading its end at once", async () => {
  let active = true;
  const { client, calls } = clientOf(path => {
    if (path.endsWith("/cancel")) {
      active = false;

      return json(cancelFixture);
    }

    return json({
      ...storedSession,
      turn_active: active,
      turn_message_id: active ? "elsewhere" : null
    });
  }, {}, { reconcilePauseMs: 60_000 });

  await client.openSession("session-1");
  expect(client.getState().status).toBe("observing");
  await client.cancel();

  expect(calls.find(call => call.path.endsWith("/cancel"))?.init.body).toEqual({ message_id: "elsewhere" });
  await until(() => client.getState().status === "idle");
  expect(client.getState().cancelling).toBe(false);
});

it("says that a stop failed, and ends the turn by leaving its stream", async () => {
  const live = controlledStream();
  let left: AbortSignal | undefined;
  const { client, codes } = clientOf((path, init) => {
    if (path === "/chat") {
      left = init.signal;

      return live.response;
    }

    return path.endsWith("/cancel") ? refusal(503, "storage_unavailable") : json(storedSession);
  });

  live.push(TURN_START);
  await client.send("hello");
  await client.cancel();
  expect(codes()).toEqual(["cancel_failed"]);
  expect(left?.aborted).toBe(true);
});
