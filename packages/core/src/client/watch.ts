// The watch on a turn the server runs without the view's stream.

import type { SessionRecord } from "./record";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { View } from "./view";

import { TransportError } from "../transport";

/**
 * The longest pause between a watch's reads.
 */
const MAX_WATCH_PAUSE_MS = 8000;

export interface Watch {
  /**
   * Read the session back until the turn ends, then show its record.
   */
  run: (sessionId: string, generation: number) => Promise<void>;
  /**
   * Cut the pause short: a stop wants the watched turn's end read now.
   */
  wake: () => void;
}

export interface WatchParts {
  store: Store;
  view: View;
  requests: Requests;
  record: SessionRecord;
  pause: number;
}

export function createWatch({
  store,
  view,
  requests,
  record,
  pause: firstPause
}: WatchParts): Watch {
  let wakeWatch: (() => void) | null = null;

  // Resolves whether a stop cut the pause short.
  function watchPause(ms: number): Promise<boolean> {
    return new Promise(resolve => {
      const timer = setTimeout(() => {
        wakeWatch = null;
        resolve(false);
      }, ms);

      wakeWatch = () => {
        clearTimeout(timer);
        wakeWatch = null;
        resolve(true);
      };
    });
  }

  return {
    wake: () => wakeWatch?.(),

    run: async (sessionId, generation) => {
      let pause = firstPause;

      for (;;) {
        const woken = await watchPause(pause);

        if (generation !== view.generation) {
          return;
        }

        try {
          const detail = await requests.readSession(sessionId);

          if (generation !== view.generation) {
            return;
          }

          if (!detail.turn_active) {
            view.observed = null;
            record.show(detail, { status: "idle", cancelling: false });

            return;
          }

          view.observed = detail.turn_message_id;
        } catch (error) {
          if (error instanceof TransportError && [401, 403, 404].includes(error.status)) {
            // Gone, or no longer the caller's to read: nothing left to watch.
            if (generation === view.generation) {
              view.observed = null;
              store.setState({ status: "idle", cancelling: false });
            }

            return;
          }
        }

        // A stop was delivered: its end is near, so read at the first pace again.
        pause = woken ? firstPause : Math.min(pause * 2, MAX_WATCH_PAUSE_MS);
      }
    }
  };
}
