// A stop of the running turn, wherever it runs.

import type { CancelRequest, CancelResponse } from "../protocol";
import type { Drafts } from "./draft";
import type { Errors } from "./errors";
import type { Queue } from "./queue";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { RunningTurn, View } from "./view";

import { draftOf } from "./queue";
import { sessionPath } from "./requests";

/**
 * How long a stop the server cannot place yet waits for the turn to start.
 */
export const CANCEL_GRACE_MS = 3000;

export interface Stop {
  cancel: () => Promise<void>;
  /**
   * Ask the server to stop `turn`, where a stop of it was asked and not taken yet; the view settles
   * when the turn's end arrives — on its stream, or at the watch's next read.
   */
  deliver: (turn: RunningTurn) => Promise<void>;
}

export interface StopParts {
  store: Store;
  view: View;
  requests: Requests;
  errors: Errors;
  drafts: Drafts;
  queue: Queue;
  grace: number;
}

export function createStop({
  store,
  view,
  requests,
  errors,
  drafts,
  queue,
  grace
}: StopParts): Stop {
  // Ask the server to stop the turn `messageId` started; resolves whether it runs one to stop.
  async function request(sessionId: string, messageId: string): Promise<boolean> {
    const { status } = await requests.call<CancelResponse>(`${sessionPath(sessionId)}/cancel`, {
      method: "POST",
      body: { message_id: messageId } satisfies CancelRequest
    });

    return status === "requested";
  }

  async function deliver(turn: RunningTurn): Promise<void> {
    if (turn.stop !== "asked") {
      return;
    }

    const { started } = turn;

    turn.stop = "taken";

    try {
      if (!await request(turn.sessionId, turn.messageId) && !started) {
        await askAgain(turn);

        return;
      }
    } catch (error) {
      if (!started) {
        await askAgain(turn);
      } else if (view.running === turn) {
        // Only the turn it was for: one that followed is none of its business.
        errors.fail("cancel_failed", error);
        // Dropping the stream still ends the turn server-side.
        turn.controller.abort();
      }

      return;
    }

    clearTimeout(turn.grace);
  }

  // The send had not reached the server as its stop did: the stop is asked again once its turn has
  // started, which may be by now.
  async function askAgain(turn: RunningTurn): Promise<void> {
    turn.stop = "asked";

    if (turn.started) {
      await deliver(turn);
    }
  }

  // Stop the turn the view watches: its end is near, and is read at once.
  async function stopObserved(sessionId: string, messageId: string): Promise<void> {
    try {
      await request(sessionId, messageId);
    } catch (error) {
      if (view.observed === messageId) {
        errors.fail("cancel_failed", error);
        store.setState({ cancelling: false });
      }

      return;
    }

    if (view.observed === messageId) {
      view.pace?.hurry();
    }
  }

  return {
    deliver,

    cancel: async () => {
      const {
        status,
        cancelling,
        sessionId
      } = store.getState();

      if (status === "idle" || cancelling) {
        return;
      }

      // What waited behind the stopped turn goes back to the user now, not when the stop lands.
      store.batch(() => {
        drafts.giveBack(queue.withdraw().map(message => draftOf(message)));
        store.setState({ cancelling: true });
      });

      const turn = view.running;

      if (turn) {
        turn.stop = "asked";

        if (!turn.started) {
          // The host may still be asked what the turn runs with, and the stop ends that; or the
          // send is on its way, and the stop waits for it. Its request is not dropped at once: that
          // would read as a client that left. A server that stays silent has it dropped after all,
          // and whether the send landed is read back.
          turn.grace = setTimeout(() => {
            if (!turn.started) {
              turn.controller.abort();
            }
          }, grace);
        }

        await deliver(turn);
      } else if (sessionId !== null && view.observed !== null) {
        await stopObserved(sessionId, view.observed);
      }
    }
  };
}
