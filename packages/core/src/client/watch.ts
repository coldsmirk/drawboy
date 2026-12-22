// The watch on a turn the server runs without the view's stream: the conversation is read back until
// no turn of it runs, then its record shown. A watch belongs to the view it is begun in, and ends
// with it.

import type { SessionDetail } from "../protocol";
import type { TellChanged } from "./changes";
import type { SessionRecord } from "./record";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { View } from "./view";

import { TransportError } from "../transport";
import { createPace } from "./pace";

/**
 * How many reads in a row may fail before the outcome of a turn never read is declared unknown.
 */
export const READ_ATTEMPTS = 3;

/**
 * How a watch ended. `"over"`: no turn runs, and the record is shown. `"gone"`: the conversation is
 * not there to read, or no longer the caller's. `"unreachable"`: the server never answered.
 * `"left"`: the view was.
 */
export type WatchEnd = "over" | "gone" | "unreachable" | "left";

export interface Watch {
  /**
   * Watch the conversation; `judge` hears each read before the view shows anything of it, and
   * rejects where the server must be asked again.
   */
  run: (sessionId: string, judge?: (detail: SessionDetail) => Promise<void>) => Promise<WatchEnd>;
}

export interface WatchParts {
  store: Store;
  view: View;
  requests: Requests;
  record: SessionRecord;
  tellChanged: TellChanged;
  pause: number;
}

// A turn known to run is waited for however long the server is away; one that never was is not.
function endedBy(error: unknown, known: boolean, misses: number): WatchEnd | null {
  if (error instanceof TransportError && (error.status === 404 || (known && [401, 403].includes(error.status)))) {
    return "gone";
  }

  return known || misses < READ_ATTEMPTS ? null : "unreachable";
}

export function createWatch({
  store,
  view,
  requests,
  record,
  tellChanged,
  pause
}: WatchParts): Watch {
  // A turn runs: the one the view waited for, or another that followed it, whose conversation shows.
  function showRunning(detail: SessionDetail): void {
    store.batch(() => {
      if (detail.turn_message_id !== view.observed) {
        view.observe(detail.turn_message_id);
        record.show(detail);
      }

      if (store.getState().status !== "observing") {
        store.setState({ status: "observing" });
      }
    });
  }

  return {
    run: async (sessionId, judge) => {
      const { signal } = view;
      const pace = createPace(pause, signal);
      let misses = 0;

      view.pace = pace;

      for (;;) {
        await pace.wait();

        if (signal.aborted) {
          return "left";
        }

        try {
          const detail = await requests.readSession(sessionId);

          if (!signal.aborted) {
            await judge?.(detail);
          }

          if (signal.aborted) {
            return "left";
          }

          if (!detail.turn_active) {
            view.observe(null);
            record.show(detail, { status: "idle", cancelling: false });
            tellChanged(sessionId);

            return "over";
          }

          showRunning(detail);
        } catch (error) {
          if (signal.aborted) {
            return "left";
          }

          misses += 1;

          const end = endedBy(error, store.getState().status === "observing", misses);

          if (end !== null) {
            view.observe(null);

            return end;
          }
        }
      }
    }
  };
}
