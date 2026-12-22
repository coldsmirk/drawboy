// The card that waits for the user, from its request to its answer.

import type { AnswerOutcome, AssistantClient } from "../client";
import type { AnswerResponse, Frame, InteractionAnswer } from "../protocol";
import type { Errors } from "./errors";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { View } from "./view";

import { deliverAnswer } from "../answer-delivery";
import { answerOf, sameAnswer } from "../interactions";
import { hasEnded } from "../reducer";
import { createPace } from "./pace";
import { sessionPath } from "./requests";
import { toolPartOf } from "./tool-part";

/**
 * How many times an answer is sent whose request breaks off without a word of the server's.
 */
const ANSWER_ATTEMPTS = 3;

export interface Cards {
  /**
   * The stream asked for a card.
   */
  requested: (frame: Extract<Frame, { type: "interaction_request" }>) => void;
  /**
   * The stream said a card was resolved.
   */
  resolved: (id: string) => void;
  /**
   * No card waits any more: the view's turn is over, or the view has no stream to be told on.
   */
  clear: () => void;
  /**
   * Answer the card `id` names. The card stays, inert, from here on: the stream lets it go, and only
   * an answer that reached no card makes it answerable again.
   */
  answer: AssistantClient["answerInteraction"];
}

export interface CardParts {
  store: Store;
  view: View;
  requests: Requests;
  errors: Errors;
  pause: number;
}

export function createCards({
  store,
  view,
  requests,
  errors,
  pause
}: CardParts): Cards {
  // The answer on its way, which the same answer given again joins.
  let travelling: { id: string; answer: InteractionAnswer; outcome: Promise<AnswerOutcome> } | null = null;

  // Send the answer to the waiting card `id` of the call `callId`.
  async function send(sessionId: string, callId: string, id: string, answer: InteractionAnswer): Promise<AnswerOutcome> {
    const { signal } = view;
    const pace = createPace(pause);

    // What the card says of the answer, as the stream or the record shows it.
    const verdict = () => {
      const call = toolPartOf(store.getState().messages, callId);
      const taken = call && answerOf(call, id);

      if (taken !== undefined) {
        return sameAnswer(taken, answer) ? "landed" : "stale";
      }

      return signal.aborted || store.getState().status === "idle" || (call !== undefined && hasEnded(call)) ? "stale" : null;
    };

    const delivery = await deliverAnswer({
      post: () => requests.call<AnswerResponse>(
        `${sessionPath(sessionId)}/interactions/${encodeURIComponent(id)}`,
        { method: "POST", body: answer }
      ),
      verdict,
      told: () => store.until(() => verdict() !== null),
      pause: pace.wait,
      attempts: ANSWER_ATTEMPTS
    });

    if (delivery.outcome === "landed") {
      return "landed";
    }

    if (delivery.outcome === "failed" && store.getState().pendingInteraction?.interaction.id === id) {
      store.setState({ answering: false });
    }

    errors.fail(delivery.outcome === "stale" ? "interaction_stale" : "interaction_failed", delivery.cause);

    return delivery.outcome;
  }

  return {
    requested: ({
      tool_call_id: callId,
      name,
      interaction
    }) => {
      store.setState({
        pendingInteraction: {
          tool_call_id: callId,
          name,
          interaction
        },
        answering: false
      });
    },

    resolved: id => {
      if (store.getState().pendingInteraction?.interaction.id === id) {
        store.setState({ pendingInteraction: null, answering: false });
      }
    },

    clear: () => {
      if (store.getState().pendingInteraction !== null) {
        store.setState({ pendingInteraction: null, answering: false });
      }
    },

    answer: async (id, answer) => {
      if (travelling?.id === id && sameAnswer(travelling.answer, answer)) {
        return await travelling.outcome;
      }

      const {
        pendingInteraction: pending,
        sessionId,
        answering
      } = store.getState();

      if (pending?.interaction.id !== id || sessionId === null || answering) {
        errors.raise("interaction_stale");

        return "stale";
      }

      store.setState({ answering: true });

      const outcome = send(sessionId, pending.tool_call_id, id, answer);

      travelling = {
        id,
        answer,
        outcome
      };

      try {
        return await outcome;
      } finally {
        if (travelling.outcome === outcome) {
          travelling = null;
        }
      }
    }
  };
}
