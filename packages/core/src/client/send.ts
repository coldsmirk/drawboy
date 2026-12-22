// What becomes of a message the user sends.

import type { AssistantClient, AssistantClientState, SendOptions, SendResolution } from "../client";
import type { Cards } from "./cards";
import type { Draft } from "./draft";
import type { Queue } from "./queue";
import type { Store } from "./store";
import type { Turns } from "./turn";

import { nanoid } from "nanoid";

import { answersApproval, currentModel } from "../client";
import { sentAs } from "../reducer";

export interface Sending {
  send: AssistantClient["send"];
  askAgain: AssistantClient["askAgain"];
}

export interface SendingParts {
  store: Store;
  turns: Turns;
  queue: Queue;
  cards: Cards;
  draft: Draft;
}

// The options a message goes out with: the model it goes to is the one shown as it is sent — a
// queued message keeps it.
function addressed(state: AssistantClientState, options: SendOptions): SendOptions {
  const model = options.model ?? currentModel(state)?.id;

  return model === undefined ? options : { ...options, model };
}

// Whether a message cannot go out from this view, whatever it says.
function closed({
  loadingSession,
  compactingSession,
  sessionId
}: AssistantClientState): boolean {
  return loadingSession || (compactingSession !== null && compactingSession === sessionId);
}

export function createSending({
  store,
  turns,
  queue,
  cards,
  draft
}: SendingParts): Sending {
  // Decline the waiting approval with what the user says instead. Words that do not go through go
  // back to the user.
  async function decline(words: string, options: SendOptions): Promise<SendResolution> {
    if (await cards.answer({ approved: false, words })) {
      return "answered";
    }

    draft.handBack([
      {
        id: nanoid(),
        text: words,
        options
      }
    ]);

    return "rolled_back";
  }

  // Run a turn now, and whatever waits behind it after.
  async function sendNow(text: string, options: SendOptions): Promise<SendResolution> {
    const resolution = await turns.run(text, options);

    queue.drain();

    return resolution;
  }

  return {
    send: async (text, sendOptions = {}) => {
      const trimmed = text.trim();
      const wordsAlone = (sendOptions.attachments ?? []).length === 0;

      if ((trimmed === "" && wordsAlone) || closed(store.getState())) {
        return "refused";
      }

      if (wordsAlone && answersApproval(store.getState())) {
        return await decline(trimmed, sendOptions);
      }

      const options = addressed(store.getState(), sendOptions);

      if (store.getState().status !== "idle") {
        queue.add(trimmed, options);

        return "queued";
      }

      return await sendNow(trimmed, options);
    },

    askAgain: async context => {
      const state = store.getState();
      const question = state.messages.findLast(message => message.role === "user");
      const sent = question === undefined ? null : sentAs(question);

      if (sent === null || state.status !== "idle" || closed(state)) {
        return "refused";
      }

      return await sendNow(sent.text, addressed(state, { attachments: sent.attachments, ...context !== undefined && { context } }));
    }
  };
}
