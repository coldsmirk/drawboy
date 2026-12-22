// A stop of the running turn, wherever it runs.

import type { CancelRequest, CancelResponse } from "../protocol";
import type { Draft } from "./draft";
import type { Notices } from "./notices";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { RunningTurn, View } from "./view";
import type { Watch } from "./watch";

import { sessionPath } from "./requests";

/**
 * How long a stop pressed before the server started the turn waits for its `turn_start` (the
 * cancel travels once the turn is named) before the request is dropped after all.
 */
export const CANCEL_GRACE_MS = 3000;

/**
 * Ask the server to stop the turn `messageId` started.
 */
export function requestCancel(requests: Requests, sessionId: string, messageId: string): Promise<CancelResponse> {
  return requests.call<CancelResponse>(`${sessionPath(sessionId)}/cancel`, {
    method: "POST",
    body: { message_id: messageId } satisfies CancelRequest
  });
}

export interface Stop {
  cancel: () => Promise<void>;
  /**
   * Ask the server to stop a turn it has named; the view settles when the turn's end arrives — on
   * its stream, or at the watch's next read.
   */
  deliver: (turn: RunningTurn | null, sessionId: string, messageId: string) => Promise<void>;
}

export interface StopParts {
  store: Store;
  view: View;
  requests: Requests;
  notices: Notices;
  watch: Watch;
  draft: Draft;
  grace: number;
}

export function createStop({
  store,
  view,
  requests,
  notices,
  watch,
  draft,
  grace
}: StopParts): Stop {
  async function deliver(turn: RunningTurn | null, sessionId: string, messageId: string): Promise<void> {
    try {
      await requestCancel(requests, sessionId, messageId);
    } catch (error) {
      // Only the turn it was for: one that followed is none of its business.
      if (turn ? view.running !== turn : view.observed !== messageId) {
        return;
      }

      notices.fail("cancel_failed", error);

      if (turn) {
        // Dropping the stream still ends the turn server-side.
        turn.controller.abort();
      } else {
        store.setState({ cancelling: false });
      }

      return;
    }

    if (!turn) {
      watch.wake();
    }
  }

  return {
    deliver,

    cancel: async () => {
      const { status, cancelling } = store.getState();

      if (status === "idle" || cancelling) {
        return;
      }

      const turn = view.running;
      const sessionId = turn?.sessionId ?? store.getState().sessionId;
      const messageId = turn?.messageId ?? view.observed;

      // What waited behind the stopped turn goes back to the user now, not when the stop lands.
      draft.handBack(store.getState().queue);
      store.setState({ cancelling: true, queue: [] });

      if (turn && !turn.started) {
        // The server has not started the turn yet (or its start is in flight): the stop waits
        // for `turn_start`, which names the turn — a dropped request would read as a client
        // that left. A server that stays silent has the request dropped after all, and whether
        // the send landed is read back.
        turn.cancelled = true;
        turn.grace = setTimeout(() => {
          if (!turn.started) {
            turn.controller.abort();
          }
        }, grace);

        return;
      }

      if (sessionId !== null && messageId !== null) {
        await deliver(turn, sessionId, messageId);
      }
    }
  };
}
