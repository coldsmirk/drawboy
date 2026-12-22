// The card that waits for the user, from its request to its answer.

import type { AnswerResponse, Frame, InteractionAnswer } from "../protocol";
import type { Notices } from "./notices";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { View } from "./view";

import { deliverAnswer, holdsAnswer } from "../answer-delivery";
import { sessionPath } from "./requests";
import { sleep } from "./sleep";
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
  resolved: (frame: Extract<Frame, { type: "interaction_resolved" }>) => void;
  /**
   * Answer the waiting card; resolves whether the answer went through. The card stays, inert,
   * from here on: the stream lets it go, and only an answer that did not land makes it answerable
   * again.
   */
  answer: (answer: InteractionAnswer) => Promise<boolean>;
}

export interface CardParts {
  store: Store;
  view: View;
  requests: Requests;
  notices: Notices;
  pause: number;
}

export function createCards({
  store,
  view,
  requests,
  notices,
  pause
}: CardParts): Cards {
  // The card the stream said was resolved last.
  let resolvedInteraction: string | null = null;

  return {
    requested: frame => {
      store.setState({
        pendingInteraction: {
          id: frame.id,
          toolCallId: frame.tool_call_id,
          kind: frame.kind,
          name: frame.name,
          payload: frame.payload
        },
        answering: false
      });
    },

    resolved: frame => {
      resolvedInteraction = frame.id;

      if (store.getState().pendingInteraction?.id === frame.id) {
        store.setState({ pendingInteraction: null, answering: false });
      }
    },

    answer: async answer => {
      const {
        pendingInteraction: pending,
        sessionId,
        answering
      } = store.getState();

      if (!pending || sessionId === null || answering) {
        return false;
      }

      store.setState({ answering: true });

      const turn = view.running;
      const { generation } = view;

      const landed = (): boolean => {
        const recorded = toolPartOf(store.getState().messages, pending.toolCallId);

        return resolvedInteraction === pending.id || (recorded !== undefined && holdsAnswer(recorded, answer));
      };

      const turnOver = (): boolean => generation !== view.generation || (view.running !== turn && store.getState().status !== "observing");

      const delivery = await deliverAnswer({
        post: () => requests.call<AnswerResponse>(
          `${sessionPath(sessionId)}/interactions/${encodeURIComponent(pending.id)}`,
          { method: "POST", body: answer }
        ),
        landed,
        told: () => store.until(() => landed() || turnOver()),
        pause: () => sleep(pause),
        attempts: ANSWER_ATTEMPTS
      });

      if (delivery.outcome === "landed") {
        return true;
      }

      if (delivery.outcome === "failed" && store.getState().pendingInteraction?.id === pending.id) {
        store.setState({ answering: false });
      }

      notices.fail("interaction_failed", delivery.error);

      return false;
    }
  };
}
