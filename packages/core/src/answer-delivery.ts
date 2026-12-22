// An answer's way to the card it is for. The server's word on it is the stream's
// `interaction_resolved` or, where the stream broke, the turn's record (docs/PROTOCOL.md §5.3): the
// answer the card kept. A request that broke off says nothing of whether the answer landed: it is
// sent again, which is safe — a card takes one answer. A refusal of that sending because no card
// waits says as little: the answer sent before may have been taken, or the turn may have ended with
// the connection.

import type { AnswerResponse } from "./protocol";

import { TransportError } from "./transport";

/**
 * What became of an answer. `landed`: the card took it, and the stream lets the card go. `stale`:
 * the card took another, or its turn had ended. `failed`: it reached no card, which waits still.
 */
export type AnswerDelivery
  = | { outcome: "landed" }
    | { outcome: "stale" | "failed"; cause?: unknown };

export interface AnswerRoute {
  /**
   * One request carrying the answer. Rejects with what refused it, or cut it off.
   */
  post: () => Promise<AnswerResponse>;
  /**
   * What the card says of the answer: that it took it, that it never will, or nothing yet (`null`).
   */
  verdict: () => "landed" | "stale" | null;
  /**
   * Resolves once the card has said.
   */
  told: () => Promise<void>;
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
 * Whether the server behind any gateway gave its verdict: a client error, or a refusal of
 * drawboy's own.
 */
function isVerdict(error: unknown): error is TransportError {
  return error instanceof TransportError && (error.status < 500 || error.code !== null);
}

/**
 * Sends an answer until what became of it is known, or nothing can be.
 */
export async function deliverAnswer({
  post,
  verdict,
  told,
  pause,
  attempts
}: AnswerRoute): Promise<AnswerDelivery> {
  const settled = (cause?: unknown): AnswerDelivery => verdict() === "landed" ? { outcome: "landed" } : { outcome: "stale", cause };

  for (let attempt = 1; ; attempt += 1) {
    try {
      const { delivery } = await post();

      if (delivery === "delivered") {
        return { outcome: "landed" };
      }

      // On its way to the replica that runs the turn, where another may have come first.
      await told();

      return settled();
    } catch (error) {
      if (isVerdict(error)) {
        if (error.status !== 409) {
          return { outcome: "failed", cause: error };
        }

        // No card waits: it may have taken an earlier sending, which only the turn can tell.
        if (attempt > 1) {
          await told();
        }

        return settled(error);
      }

      if (verdict() !== null) {
        return settled(error);
      }

      if (attempt === attempts) {
        return { outcome: "failed", cause: error };
      }
    }

    await pause();

    if (verdict() !== null) {
      return settled();
    }
  }
}
