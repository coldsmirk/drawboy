// The host is told of each call's end once, however the client learned of it.

import type { ToolPart, ToolState } from "../protocol";
import type { Call } from "./testing";

import { expect, it } from "vitest";

import {
  asks,
  clientOf,
  controlledStream,
  FINISH,
  gatewayError,
  inputOf,
  json,
  messageIdOf,
  recordedCall,
  recordedTurn,
  recordOf,
  replied,
  resolves,
  SESSION,
  sse,
  TURN_START,
  until,
  userSaid

} from "./testing";

function toldOf(told: ToolPart[]): Array<[string, ToolState]> {
  return told.map(call => [call.tool_call_id, call.state]);
}

// A client whose chat stream the test speaks on, and whose reads of a conversation `read` answers;
// every message sent is on record.
function listening(read: (path: string, calls: Call[]) => Response) {
  const live = controlledStream();
  const told: ToolPart[] = [];
  const wired = clientOf(path => {
    if (path === "/chat") {
      return live.response;
    }

    return path.includes("/messages/") ? json({ position: 0 }) : read(path, wired.calls);
  }, {
    onToolResult: call => {
      told.push(call);
    }
  });

  return {
    ...wired,
    live,
    told
  };
}

it("gives the call as the view shows it", async () => {
  const told: ToolPart[] = [];
  const { client } = clientOf(() => sse(recordedTurn.frames), {
    onToolResult: call => {
      told.push(call);
    }
  });
  const user = recordedTurn.messages[0] as { parts: Array<{ text: string }> };

  await client.send(user.parts[0]?.text ?? "");
  await until(() => client.getState().status === "idle");

  const shown = client.getState().messages.flatMap(message => message.role === "assistant" ? message.parts.filter(part => part.type === "tool") : []);

  expect(told.length).toBeGreaterThan(0);
  expect(told).toEqual(shown);
});

it.each([
  { read: "the turn has ended", runningReads: 0 },
  { read: "the turn runs on", runningReads: 2 }
])("tells of a call from the record, once, where the stream broke after its approval and $read", async ({ runningReads }) => {
  const running = [userSaid("save it"), replied(recordedCall("c1", "output_unknown"))];
  const ended = [userSaid("save it"), replied(recordedCall("c1", "output_available"), recordedCall("c2", "output_error"))];
  let reads = 0;
  const {
    client,
    live,
    told
  } = listening((_path, calls) => {
    reads += 1;

    const record = reads <= runningReads ? recordOf(running, messageIdOf(calls)) : recordOf(ended);

    return json(record);
  });

  live.push(TURN_START, { type: "step_start" }, inputOf("c1"), asks("i1"), resolves("i1", { approved: true }));
  await client.send("save it");
  await until(() => client.getState().pendingInteraction === null && client.getState().messages.length === 2);
  expect(told).toEqual([]);
  live.close();
  await until(() => client.getState().status === "idle");

  expect(told).toEqual([recordedCall("c1", "output_available"), recordedCall("c2", "output_error")]);

  // Reading the conversation again tells nothing new.
  await client.openSession(SESSION);
  expect(told).toHaveLength(2);
});

it("tells nothing twice of a call the stream had settled before it broke", async () => {
  const calls = replied(recordedCall("c1", "output_available"), recordedCall("c2", "output_available"));
  const record = recordOf([userSaid("save it"), calls]);
  const {
    client,
    live,
    told
  } = listening(() => json(record));

  live.push(TURN_START, { type: "step_start" }, inputOf("c1"), {
    type: "tool_output_available",
    tool_call_id: "c1",
    name: "save_note",
    output: {}
  });
  await client.send("save it");
  await until(() => told.length === 1);
  live.close();
  await until(() => client.getState().status === "idle");

  expect(toldOf(told)).toEqual([["c1", "output_available"], ["c2", "output_available"]]);
});

it("tells of a watched turn's calls as it ends, not of those ended when it was opened", async () => {
  const earlier = [userSaid("earlier"), replied(recordedCall("c0", "output_unknown")), userSaid("now")];
  const running = recordOf([
    ...earlier,
    replied(recordedCall("c1", "output_available"), recordedCall("c2", "output_unknown"), recordedCall("c3", "not_executed"))
  ], "m2");
  const ended = recordOf([
    ...earlier,
    replied(
      recordedCall("c1", "output_available"),
      recordedCall("c2", "output_available"),
      recordedCall("c3", "not_executed"),
      recordedCall("c4", "output_denied")
    )
  ]);
  let turnRuns = true;
  const { client, told } = listening(() => json(turnRuns ? running : ended));

  await client.openSession(SESSION);
  expect(told).toEqual([]);
  turnRuns = false;
  await until(() => client.getState().status === "idle");

  expect(toldOf(told)).toEqual([["c2", "output_available"], ["c3", "not_executed"], ["c4", "output_denied"]]);
});

it("tells nothing as another conversation takes the view's place", async () => {
  const mine = recordOf([userSaid("save it"), replied(recordedCall("c1", "output_available"))]);
  const other = recordOf([userSaid("hi"), replied(recordedCall("c5", "output_available"))], null, "other");
  const {
    client,
    live,
    told
  } = listening(path => json(path === "/sessions/other" ? other : mine));

  live.push(TURN_START, { type: "step_start" }, inputOf("c1"));
  await client.send("save it");
  await until(() => client.getState().messages.length === 2);
  await client.openSession("other");
  await client.openSession(SESSION);

  expect(told).toEqual([]);
});

it("tells of a call the view gave up on, once the record is read", async () => {
  const record = recordOf([userSaid("save it"), replied(recordedCall("c1", "output_available"))]);
  let reachable = false;
  const {
    client,
    live,
    told
  } = listening(() => reachable ? json(record) : gatewayError());

  live.push(TURN_START, { type: "step_start" }, inputOf("c1"));
  await client.send("save it");
  await until(() => client.getState().messages.length === 2);
  live.close();
  await until(() => client.getState().status === "idle");
  expect(told).toEqual([]);
  reachable = true;
  await client.openSession(SESSION);

  expect(toldOf(told)).toEqual([["c1", "output_available"]]);
});

it("hears nothing of a call that has not ended", async () => {
  const {
    client,
    live,
    told
  } = listening(() => json(recordOf([])));

  live.push(TURN_START, { type: "step_start" }, inputOf("c1"), asks("i1"), {
    type: "data",
    tool_call_id: "c1",
    data_type: "note.preview",
    payload: 1
  }, FINISH);
  await client.send("save it");
  await until(() => client.getState().status === "idle");
  expect(told).toEqual([]);
});
