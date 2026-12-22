// An answer's way to the card it is for. The server's word on it is the stream's
// `interaction_resolved` or, where the stream broke, the turn's record (docs/PROTOCOL.md §5.3). A
// request that broke off says nothing of whether the answer landed: it is sent again, which is safe
// — a card takes one answer. A refusal of that sending because no card waits says as little: the
// answer sent before may have been taken, or the turn may have ended with the connection.

import type { AssistantPart, InteractionAnswer, ToolState } from "./protocol";

import { TransportError } from "./transport";

/**
 * What became of an answer. `landed`: the card took it, and the stream lets the card go. `stale`:
 * the card had been answered already, or its turn had ended. `failed`: it reached no card, which
 * waits still.
 */
export type AnswerDelivery
  = | { outcome: "landed" }
    | { outcome: "stale" | "failed"; error: unknown };

/**
 * How a call ended whose card was answered: one still waiting as its turn ended is `interrupted`.
 */
const ANSWERED_STATES: ReadonlySet<ToolState> = new Set(["output_available", "output_error", "output_denied", "output_unknown"]);

export interface AnswerRoute {
  /**
   * One request carrying the answer. Rejects with what refused it, or cut it off.
   */
  post: () => Promise<unknown>;
  /**
   * Whether the stream, or the turn's record, has said the answer landed.
   */
  landed: () => boolean;
  /**
   * Resolves once the answer is said to have landed, or the turn is over and its record shown.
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
 * Whether `call`, as the turn's record holds it, was answered with `answer`: what the user said
 * instead of approving stands with it, and a verdict without words left it run or denied.
 */
export function holdsAnswer(call: Extract<AssistantPart, { type: "tool" }>, answer: InteractionAnswer): boolean {
  return "words" in answer && answer.words !== undefined
    ? call.words === answer.words
    : ANSWERED_STATES.has(call.state);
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
  landed,
  told,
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

        // No card waits: it may have taken an earlier sending, which only the turn can tell.
        if (attempt > 1) {
          await told();
        }

        return landed() ? { outcome: "landed" } : { outcome: "stale", error };
      }

      if (landed()) {
        return { outcome: "landed" };
      }

      if (attempt === attempts) {
        return { outcome: "failed", error };
      }
    }

    await pause();

    if (landed()) {
      return { outcome: "landed" };
    }
  }
}
