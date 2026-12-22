// An answer's way to the card it is for. The server's word on it is the stream's
// `interaction_resolved` (docs/PROTOCOL.md §5.3), so a request that broke off says nothing of
// whether the answer landed: it is sent again, which is safe — a card takes one answer — until the
// server gives a verdict or the stream has given it.

import { TransportError } from "./transport";

/**
 * What became of an answer. `landed`: the card took it, and the stream lets the card go. `stale`:
 * the card had been answered already, or its turn had ended. `failed`: it reached no card, which
 * waits still.
 */
export type AnswerDelivery
  = | { outcome: "landed" }
    | { outcome: "stale" | "failed"; error: unknown };

export interface AnswerRoute {
  /**
   * One request carrying the answer. Rejects with what refused it, or cut it off.
   */
  post: () => Promise<unknown>;
  /**
   * Whether the stream has said the card is resolved.
   */
  resolved: () => boolean;
  /**
   * The pause before the answer is sent again.
   */
  pause: () => Promise<void>;
  /**
   * How many times it is sent before it is given up.
   */
  attempts: number;
}

/**
 * Whether the server behind any gateway gave its verdict: a client error, or a refusal in the
 * protocol's own shape.
 */
function isVerdict(error: unknown): error is TransportError {
  return error instanceof TransportError && (error.status < 500 || error.code !== "http_error");
}

/**
 * Sends an answer until what became of it is known, or nothing can be.
 */
export async function deliverAnswer({
  post,
  resolved,
  pause,
  attempts
}: AnswerRoute): Promise<AnswerDelivery> {
  for (let attempt = 1; ; attempt += 1) {
    try {
      await post();

      return { outcome: "landed" };
    } catch (error) {
      if (isVerdict(error)) {
        if (error.status !== 409) {
          return { outcome: "failed", error };
        }

        // The card this answer was sent to before no longer waits: that sending is what it took.
        return attempt > 1 ? { outcome: "landed" } : { outcome: "stale", error };
      }

      if (resolved()) {
        return { outcome: "landed" };
      }

      if (attempt === attempts) {
        return { outcome: "failed", error };
      }
    }

    await pause();

    if (resolved()) {
      return { outcome: "landed" };
    }
  }
}
