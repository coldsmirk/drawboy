// What becomes of a message the user sends.

import type { AssistantClient, AssistantClientState, SendOptions, SendOutcome } from "../client";
import type { Cards } from "./cards";
import type { Drafts } from "./draft";
import type { Queue } from "./queue";
import type { Store } from "./store";
import type { Landing, Turns } from "./turn";

import { currentModel, waitingApproval } from "../client";
import { sentAs } from "../reducer";

export interface Sending extends Pick<AssistantClient, "askAgain" | "send" | "submitDraft"> {
  /**
   * Send what waits, one after the other, once the view can.
   */
  drain: () => void;
}

export interface SendingParts {
  store: Store;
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

// Whether a message cannot go out from this view, whatever it says.
function closed({
  loadingSession,
  compactingSession,
  sessionId
}: AssistantClientState): boolean {
  return loadingSession || (compactingSession !== null && compactingSession === sessionId);
}

function isEmpty(text: string, { attachments = [] }: SendOptions): boolean {
  return text.trim() === "" && attachments.length === 0;
}

export function createSending({
  store,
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

  async function send(text: string, options: SendOptions = {}): Promise<SendOutcome> {
    const state = store.getState();

    if (isEmpty(text, options) || closed(state)) {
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

  // Decline the approval `id` with the draft's words, which go back into it where they do not land.
  async function decline(id: string): Promise<"answered" | "failed"> {
    const words = drafts.take();

    if (await cards.answer(id, { approved: false, reason: words.text.trim() }) === "landed") {
      return "answered";
    }

    drafts.giveBack([words]);

    return "failed";
  }

  return {
    drain,
    send,

    submitDraft: async (options = {}) => {
      const state = store.getState();
      const { text, attachments } = state.draft;
      const approval = attachments.length === 0 && text.trim() !== "" ? waitingApproval(state) : null;

      if (approval !== null) {
        return await decline(approval.id);
      }

      if (isEmpty(text, { attachments }) || closed(state)) {
        return "refused";
      }

      drafts.take();

      return await send(text, { ...options, attachments });
    },

    askAgain: async (options = {}) => {
      const state = store.getState();
      const question = state.messages.findLast(message => message.role === "user");
      const sent = question === undefined ? null : sentAs(question);

      if (sent === null || state.status !== "idle" || closed(state)) {
        return "refused";
      }

      return await start(sent.text, addressed(state, { ...options, attachments: sent.attachments }));
    }
  };
}
