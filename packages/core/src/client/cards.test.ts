// An answer reaches the card it names, or none; and what became of it is what the card kept.

import type { InteractionAnswer } from "../protocol";
import type { LiveStream } from "./testing";

import { describe, expect, it } from "vitest";

import answerFixture from "../../../../protocol/fixtures/rest/answer.json";
import { waitingApproval } from "../client";
import {
  asks,
  clientOf,
  controlledStream,
  FINISH,
  gatewayError,
  inputOf,
  json,
  QUESTION,
  READER,
  recordedCall,
  recordOf,
  refusal,
  replied,
  resolves,
  storedSession,
  TURN_START,
  until,
  userSaid,
  withStatus
} from "./testing";

const APPROVED: InteractionAnswer = { approved: true };
const DECLINED: InteractionAnswer = { approved: false, reason: "call it Shopping" };
const delivered = () => json({ ...answerFixture, delivery: "delivered" });
const relayed = () => json({ ...answerFixture, delivery: "relayed" });
const stale = () => refusal(409, "stale_interaction");

function brokenOff(): never {
  throw new TypeError("network error");
}

// A turn whose approval `i1` waits, each of its answers answered in turn by `responses`, and read
// back from `record`.
async function parked(responses: Array<(live: LiveStream) => Response>, record: () => Response = () => json(storedSession)) {
  const live = controlledStream();
  const wired = clientOf(withStatus(path => {
    if (path.includes("/interactions/")) {
      return (responses.length > 1 ? responses.shift()! : responses[0]!)(live);
    }

    return path.startsWith("/sessions/") ? record() : live.response;
  }), {}, { reconcilePauseMs: 5 });
  const { client, calls } = wired;

  void client.send("save it");
  live.push(TURN_START, { type: "step_start" }, inputOf("c1"), asks("i1"));
  await until(() => client.getState().pendingInteraction !== null);

  return {
    ...wired,
    live,
    answers: () => calls.filter(call => call.path.includes("/interactions/")).map(call => [call.path.split("/").at(-1), call.init.body])
  };
}

describe("answerInteraction", () => {
  // Shown `delete a`, the host's own card asks something first; meanwhile the user declines, and the
  // model asks for `delete b`. The approval of the first must not reach the second.
  it("never gives another card the answer to one that is gone", async () => {
    const {
      client,
      live,
      answers,
      codes
    } = await parked([delivered]);

    live.push(resolves("i1", DECLINED), {
      type: "tool_output_denied",
      tool_call_id: "c1",
      name: "save_note"
    }, inputOf("c2"), asks("i2", "c2"));
    await until(() => client.getState().pendingInteraction?.interaction.id === "i2");

    expect(await client.answerInteraction("i1", APPROVED)).toBe("stale");
    expect(answers()).toEqual([]);
    expect(client.getState()).toMatchObject({ pendingInteraction: { interaction: { id: "i2" } }, answering: false });
    // The user meant something that did not count, and is told so.
    expect(codes()).toEqual(["interaction_stale"]);
  });

  it("keeps the card, inert, until the stream lets it go", async () => {
    const {
      client,
      live,
      answers
    } = await parked([delivered]);

    expect(await client.answerInteraction("i1", APPROVED)).toBe("landed");
    expect(answers()).toEqual([["i1", APPROVED]]);
    expect(client.getState()).toMatchObject({ pendingInteraction: { interaction: { id: "i1" } }, answering: true });

    live.push(resolves("i1", APPROVED));
    await until(() => client.getState().pendingInteraction === null);
    expect(client.getState().answering).toBe(false);
  });

  it("is given once, however often the same answer is", async () => {
    const {
      client,
      answers,
      codes
    } = await parked([delivered]);
    const outcomes = await Promise.all([client.answerInteraction("i1", APPROVED), client.answerInteraction("i1", APPROVED)]);

    expect(outcomes).toEqual(["landed", "landed"]);
    expect(answers()).toHaveLength(1);
    expect(codes()).toEqual([]);
  });

  it("leaves the card for another try where no sending gets a word", async () => {
    const {
      client,
      answers,
      codes
    } = await parked([brokenOff]);

    expect(await client.answerInteraction("i1", APPROVED)).toBe("failed");
    expect(answers()).toHaveLength(3);
    expect(client.getState()).toMatchObject({ pendingInteraction: { interaction: { id: "i1" } }, answering: false });
    expect(codes()).toEqual(["interaction_failed"]);
  });

  it("leaves a card the server says no longer waits to the stream, inert", async () => {
    const {
      client,
      live,
      answers,
      codes
    } = await parked([stale]);
    const answering = client.answerInteraction("i1", APPROVED);

    await until(() => answers().length === 1);
    expect(client.getState()).toMatchObject({ pendingInteraction: { interaction: { id: "i1" } }, answering: true });
    live.push(FINISH);
    expect(await answering).toBe("stale");
    expect(codes()).toEqual(["interaction_stale"]);
    await until(() => client.getState().status === "idle");
    expect(client.getState().pendingInteraction).toBeNull();
  });

  it.each([
    {
      said: "the same",
      answer: DECLINED,
      outcome: "landed",
      codes: []
    },
    {
      said: "another",
      answer: APPROVED,
      outcome: "stale",
      codes: ["interaction_stale"]
    }
  ] as const)("takes the stream's word where the card kept $said answer and the response was lost", async ({
    answer,
    outcome,
    codes: raised
  }) => {
    const { client, codes } = await parked([
      live => {
        live.push(resolves("i1", answer), asks("i2"));

        return brokenOff();
      }
    ]);

    expect(await client.answerInteraction("i1", DECLINED)).toBe(outcome);
    expect(codes()).toEqual(raised);
    // The next card waits, and nothing was said of it.
    await until(() => client.getState().pendingInteraction?.interaction.id === "i2");
    expect(client.getState().answering).toBe(false);
  });

  it.each([
    {
      said: "the same",
      answer: DECLINED,
      outcome: "landed"
    },
    {
      said: "another",
      answer: APPROVED,
      outcome: "stale"
    }
  ] as const)("waits for the card's own answer where it was handed to another replica, which kept $said", async ({ answer, outcome }) => {
    const { client, live } = await parked([relayed]);
    const answering = client.answerInteraction("i1", DECLINED);

    live.push(resolves("i1", answer));
    expect(await answering).toBe(outcome);
  });

  // Another view of the conversation answered first: whether it gave the same answer is what counts.
  it.each([
    {
      said: "the same",
      answer: DECLINED,
      outcome: "landed",
      codes: []
    },
    {
      said: "another",
      answer: APPROVED,
      outcome: "stale",
      codes: ["interaction_stale"]
    }
  ] as const)("takes the stream's word where another view had given the card $said answer", async ({
    answer,
    outcome,
    codes: raised
  }) => {
    const {
      client,
      live,
      answers,
      codes
    } = await parked([stale]);
    const answering = client.answerInteraction("i1", DECLINED);

    await until(() => answers().length === 1);
    live.push(resolves("i1", answer));
    expect(await answering).toBe(outcome);
    expect(answers()).toHaveLength(1);
    expect(codes()).toEqual(raised);
  });

  it("is sent again where its request broke off, and takes the stream's word where the card is gone", async () => {
    const {
      client,
      answers,
      codes
    } = await parked([
      brokenOff,
      gatewayError,
      live => {
        // The word comes after the refusal, which alone says nothing.
        setTimeout(() => {
          live.push(resolves("i1", DECLINED));
        }, 20);

        return stale();
      }
    ]);

    expect(await client.answerInteraction("i1", DECLINED)).toBe("landed");
    expect(answers()).toEqual(Array.from({ length: 3 }, () => ["i1", DECLINED]));
    expect(codes()).toEqual([]);
  });
});

describe("a message while an approval waits", () => {
  // A button of the page, "Explain this error", calls `send`: the approval is not its business.
  it("queues behind it, and answers nothing", async () => {
    const { client, answers } = await parked([delivered]);

    expect(await client.send("Explain this error", { context: { page: "incidents" } })).toBe("queued");

    expect(answers()).toEqual([]);
    expect(client.getState()).toMatchObject({
      pendingInteraction: { interaction: { id: "i1" } },
      answering: false,
      queue: [{ text: "Explain this error", options: { context: { page: "incidents" } } }]
    });
  });

  it("declines it as the submitted draft, for its reason, in the same turn", async () => {
    const { client, answers } = await parked([delivered]);

    expect(waitingApproval(client.getState())?.id).toBe("i1");
    client.setDraft({ text: "  call it Shopping ", attachments: [] });
    expect(await client.submitDraft()).toBe("answered");

    expect(answers()).toEqual([["i1", DECLINED]]);
    expect(client.getState()).toMatchObject({
      queue: [],
      status: "streaming",
      draft: { text: "" }
    });
    // Its answer is on its way: what is submitted now is a message.
    expect(waitingApproval(client.getState())).toBeNull();
    client.setDraft({ text: "and then list them", attachments: [] });
    expect(await client.submitDraft()).toBe("queued");
  });

  it("queues as the submitted draft where it has images, which no answer carries", async () => {
    const { client, answers } = await parked([delivered]);

    client.selectModel(READER);
    client.setDraft({ text: "like this", attachments: [{ media_type: "image/png", data: "iVBORw0KGgo=" }] });
    expect(await client.submitDraft()).toBe("queued");
    expect(answers()).toEqual([]);
  });

  it("queues behind a question, which its card alone answers", async () => {
    const { client, live } = await parked([delivered]);

    live.push(resolves("i1", APPROVED), {
      type: "interaction_request",
      tool_call_id: "c1",
      name: "ask_question",
      interaction: QUESTION
    });
    await until(() => client.getState().pendingInteraction?.interaction.id === "i2");
    client.setDraft({ text: "later", attachments: [] });

    expect(waitingApproval(client.getState())).toBeNull();
    expect(await client.submitDraft()).toBe("queued");
  });

  it.each([
    {
      name: "no sending gets a word",
      respond: brokenOff,
      code: "interaction_failed"
    },
    {
      name: "its card had been answered",
      respond: (live: LiveStream) => {
        live.push(resolves("i1", APPROVED));

        return stale();
      },
      code: "interaction_stale"
    }
  ])("goes back to the draft where $name", async ({ respond, code }) => {
    const { client, codes } = await parked([respond]);

    client.setDraft({ text: "call it Shopping", attachments: [] });
    expect(await client.submitDraft()).toBe("failed");
    expect(client.getState().draft.text).toBe("call it Shopping");
    expect(codes()).toEqual([code]);
  });

  // The network cuts the answer's request and the stream at once; a second sending finds no card, and
  // the turn's record holds the call.
  it.each([
    {
      ended: "unanswered",
      call: recordedCall("c1", "not_executed", {
        interactions: [
          {
            id: "i1",
            kind: "approval",
            input: {}
          }
        ]
      }),
      outcome: "failed",
      draft: "call it Shopping"
    },
    {
      ended: "declined with these words",
      call: recordedCall("c1", "output_denied", {
        interactions: [
          {
            id: "i1",
            kind: "approval",
            input: {},
            answer: DECLINED
          }
        ]
      }),
      outcome: "answered",
      draft: ""
    }
  ])("takes the record's word for it where the stream broke as well: $ended", async ({
    call,
    outcome,
    draft
  }) => {
    const { client } = await parked([
      live => {
        live.close();

        return brokenOff();
      },
      stale
    ], () => json(recordOf([userSaid("save it"), replied(call)])));

    client.setDraft({ text: "call it Shopping", attachments: [] });
    expect(await client.submitDraft()).toBe(outcome);
    expect(client.getState().draft.text).toBe(draft);
  });
});
