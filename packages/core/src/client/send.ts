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

export function createSending({
  store,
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
  // been. Resolves whether it said.
  async function readLimits(): Promise<boolean> {
    try {
      await status.load();

      return true;
    } catch (error) {
      errors.fail("send_rejected", error);

      return false;
    }
  }

  return {
    drain,
    send,

    submitDraft: async (options = {}) => {
      if (submissionOf(store.getState(), options.model) === null || (unread() && !await readLimits())) {
        return "refused";
      }

      const submission = submissionOf(store.getState(), options.model);

      if (submission === null) {
        return "refused";
      }

      const written = drafts.take();

      if ("answer" in submission) {
        const outcome = await cards.answer(submission.id, submission.answer);

        if (outcome !== "landed") {
          drafts.giveBack([written]);

          return "failed";
        }

        return "answered";
      }

      return await send(written.text, { ...options, attachments: written.attachments });
    },

    askAgain: async (options = {}) => {
      if (repeatableQuestion(store.getState(), options.model) === null || (unread() && !await readLimits())) {
        return "refused";
      }

      const state = store.getState();
      const question = repeatableQuestion(state, options.model);

      return question === null
        ? "refused"
        : await start(question.text, addressed(state, { ...options, attachments: question.attachments }));
    }
  };
}
