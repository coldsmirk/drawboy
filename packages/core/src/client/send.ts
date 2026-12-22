// What becomes of a message the user sends.

import type { AssistantClient, AssistantClientState, Draft, SendOptions, SendOutcome } from "../client";
import type { DraftAnswer } from "../obstacle";
import type { Cards } from "./cards";
import type { Drafts } from "./draft";
import type { Errors } from "./errors";
import type { Queue } from "./queue";
import type { Status } from "./status";
import type { Store } from "./store";
import type { Landing, Turns } from "./turn";
import type { View } from "./view";

import { currentModel } from "../client";
import { canSend, draftAnswer, draftObstacle, messageObstacle, repeatableQuestion } from "../obstacle";

export interface Sending extends Pick<AssistantClient, "askAgain" | "send" | "submitDraft"> {
  /**
   * Send what waits, one after the other, once the view can.
   */
  drain: () => void;
}

export interface SendingParts {
  store: Store;
  view: View;
  errors: Errors;
  status: Status;
  turns: Turns;
  queue: Queue;
  cards: Cards;
  drafts: Drafts;
}

// The options a message goes out with: the model it goes to is the one shown as it is sent — a
// queued message keeps it.
function addressed(state: AssistantClientState, options: SendOptions): SendOptions {
  const model = options.model ?? currentModel(state)?.id;

  return model === undefined ? options : { ...options, model };
}

function isEmpty(text: string, { attachments = [] }: SendOptions): boolean {
  return text.trim() === "" && attachments.length === 0;
}

// What the draft is as it goes: the answer to the approval that waits, or a message; `null` where it
// cannot go.
function submissionOf(state: AssistantClientState, model: string | undefined): Draft | DraftAnswer | null {
  const { draft } = state;

  if (isEmpty(draft.text, draft) || draftObstacle(state, model) !== null) {
    return null;
  }

  return draftAnswer(state) ?? (canSend(state) ? draft : null);
}

// The card a submission answers; `null` for a message.
function cardOf(submission: Draft | DraftAnswer | null): string | null {
  return submission !== null && "answer" in submission ? submission.id : null;
}

export function createSending({
  store,
  view,
  errors,
  status,
  turns,
  queue,
  cards,
  drafts
}: SendingParts): Sending {
  // Run a turn now, and whatever waits behind it after; resolves as its message has landed or not.
  function start(text: string, options: SendOptions): Promise<Landing> {
    return new Promise(landed => {
      void turns.run(text, options, landed).then(drain);
    });
  }

  function drain(): void {
    const next = queue.next();

    if (next) {
      void start(next.text, next.options);
    }
  }

  function unread(): boolean {
    return store.getState().assistant === null;
  }

  async function send(text: string, options: SendOptions = {}): Promise<SendOutcome> {
    const state = store.getState();
    const { attachments = [], model } = options;

    if (isEmpty(text, options) || !canSend(state) || messageObstacle(state, { text, attachments }, model) !== null) {
      return "refused";
    }

    const words = text.trim();
    const going = addressed(state, options);

    if (state.status !== "idle") {
      queue.add(words, going);

      return "queued";
    }

    return await start(words, going);
  }

  // The server says what it takes: it is asked before what a user wrote goes out, where it has not
  // been. What the user did is settled as they did it, so once the server has said, it stands only in
  // the view it was done in, and while it `holds` there.
  async function standsOnceRead(holds: () => boolean): Promise<boolean> {
    const { signal } = view;

    try {
      await status.load();
    } catch (error) {
      if (!signal.aborted) {
        errors.fail("send_rejected", error);
      }

      return false;
    }

    return !signal.aborted && holds();
  }

  return {
    drain,
    send,

    submitDraft: async (options = {}) => {
      const { draft } = store.getState();
      const submission = submissionOf(store.getState(), options.model);

      // The same draft still, going where it went: to the same card, or to none.
      const holds = (): boolean => {
        const state = store.getState();
        const now = submissionOf(state, options.model);

        return state.draft === draft && now !== null && cardOf(now) === cardOf(submission);
      };

      if (submission === null || (unread() && !await standsOnceRead(holds))) {
        return "refused";
      }

      drafts.take();

      if ("answer" in submission) {
        const outcome = await cards.answer(submission.id, submission.answer);

        if (outcome !== "landed") {
          drafts.giveBack([draft]);

          return "failed";
        }

        return "answered";
      }

      return await send(draft.text, { ...options, attachments: draft.attachments });
    },

    askAgain: async (options = {}) => {
      const { messages } = store.getState();
      const question = repeatableQuestion(store.getState(), options.model);

      // The latest question still, of a conversation nothing was added to.
      const holds = (): boolean => {
        const state = store.getState();

        return state.messages === messages && repeatableQuestion(state, options.model) !== null;
      };

      if (question === null || (unread() && !await standsOnceRead(holds))) {
        return "refused";
      }

      return await start(question.text, addressed(store.getState(), { ...options, attachments: question.attachments }));
    }
  };
}
