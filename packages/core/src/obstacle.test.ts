import type { AssistantClientState, Draft } from "./client";

import { describe, expect, it } from "vitest";

import { asks, clientOf, NEVER, READER, STATUS } from "./client/testing";
import { answerObstacle, draftObstacle, messageObstacle } from "./obstacle";

const LIMITS = {
  max_message_chars: 5,
  max_attachments: 2,
  max_attachment_bytes: 3,
  max_answer_bytes: 60
};
const SMALL = { media_type: "image/png", data: "AAAA" };
const LARGE = { media_type: "image/png", data: "AAAAAAAA" };

function stateOf(patch: Partial<AssistantClientState> = {}): AssistantClientState {
  return {
    ...clientOf(() => NEVER).client.getState(),
    assistant: { ...STATUS, limits: LIMITS },
    ...patch
  };
}

function waiting(): Partial<AssistantClientState> {
  const { interaction } = asks("i1") as Extract<ReturnType<typeof asks>, { type: "interaction_request" }>;

  return {
    status: "streaming",
    pendingInteraction: {
      tool_call_id: "c1",
      name: "save_note",
      interaction
    }
  };
}

describe("messageObstacle", () => {
  it.each<{ name: string; message: Draft; model?: string; obstacle: ReturnType<typeof messageObstacle> }>([
    {
      name: "words within the limit, however they are spaced",
      message: { text: "  12345 ", attachments: [] },
      obstacle: null
    },
    {
      name: "characters counted as the server does",
      message: { text: "🙂🙂🙂🙂🙂", attachments: [] },
      obstacle: null
    },
    {
      name: "words past it",
      message: { text: "123456", attachments: [] },
      obstacle: {
        code: "message_too_long",
        characters: 6,
        max: 5
      }
    },
    {
      name: "an image the default model does not read",
      message: { text: "", attachments: [SMALL] },
      obstacle: { code: "images_unsupported" }
    },
    {
      name: "images the model it names reads",
      message: { text: "", attachments: [SMALL, SMALL] },
      model: READER,
      obstacle: null
    },
    {
      name: "one image too many",
      message: { text: "", attachments: [SMALL, SMALL, SMALL] },
      model: READER,
      obstacle: {
        code: "too_many_images",
        images: 3,
        max: 2
      }
    },
    {
      name: "an image too large",
      message: { text: "", attachments: [SMALL, LARGE] },
      model: READER,
      obstacle: {
        code: "image_too_large",
        bytes: 6,
        max: 3
      }
    }
  ])("judges $name", ({
    message,
    model,
    obstacle
  }) => {
    expect(messageObstacle(stateOf(), message, model)).toEqual(obstacle);
  });

  it("knows of nothing in the way before the status is read", () => {
    expect(messageObstacle(stateOf({ assistant: null }), { text: "123456", attachments: [LARGE] })).toBeNull();
  });
});

describe("draftObstacle", () => {
  it("holds words that decline an approval to what an answer carries, not a message", () => {
    const draft = { text: "123456", attachments: [] };
    const state = stateOf({ ...waiting(), draft });

    expect(draftObstacle(state)).toBeNull();
    expect(draftObstacle({ ...state, draft: { ...draft, text: "改成三天".repeat(4) } })).toMatchObject({ code: "answer_too_long", max: 60 });
    // On its way already: what is written now is a message.
    expect(draftObstacle({ ...state, answering: true })).toMatchObject({ code: "message_too_long" });
  });

  it("follows the model picked for the next turn", () => {
    const state = stateOf({ draft: { text: "", attachments: [SMALL] } });

    expect(draftObstacle(state)).toEqual({ code: "images_unsupported" });
    expect(draftObstacle({ ...state, model: READER })).toBeNull();
  });
});

describe("answerObstacle", () => {
  it("measures the answer's JSON in bytes", () => {
    const state = stateOf();
    const typed = {
      question_id: "q1",
      selected: [],
      text: "三".repeat(10)
    };

    expect(answerObstacle(state, { approved: true })).toBeNull();
    expect(answerObstacle(state, { answers: [typed] })).toMatchObject({ code: "answer_too_long", max: 60 });
  });
});
