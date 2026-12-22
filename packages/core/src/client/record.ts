// The server's record of the view's conversation, read back where no stream says it.

import type { AssistantClientState } from "../client";
import type { MessageRecord, SessionDetail } from "../protocol";
import type { TurnReduction } from "../reducer";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { ToolResults } from "./tool-results";
import type { View } from "./view";

import { appendNotice, settleInterrupted } from "../reducer";
import { TransportError } from "../transport";
import { sessionPath } from "./requests";
import { sleep } from "./sleep";
import { usageOf } from "./usage";

/**
 * Read-backs of a broken turn before its outcome is declared unknown.
 */
const RECONCILE_ATTEMPTS = 3;

/**
 * How a turn's exchange ended for the view: shown as the server has it, rolled back, or still
 * running server-side (the view watches it).
 */
export type Verdict = "settled" | "rolled_back" | "running";

export interface SessionRecord {
  /**
   * Show the record of the view's conversation in place of its messages, and tell of each call it
   * shows ended that the host has not heard of.
   */
  show: (detail: SessionDetail, patch?: Partial<AssistantClientState>) => void;
  /**
   * Show it when something another view of the conversation started changed it (a compaction
   * begun before the view was reopened).
   */
  refresh: (sessionId: string) => Promise<void>;
  /**
   * Whether a send whose request got no answer landed: `null` when the server cannot say.
   */
  landed: (sessionId: string, messageId: string) => Promise<boolean | null>;
  /**
   * The stream broke before `finish`: show what the server recorded — or, while a turn still runs
   * there, leave the view to watch it.
   */
  reconcile: (sessionId: string, messageId: string, reduction: TurnReduction, generation: number) => Promise<Verdict>;
}

export interface RecordParts {
  store: Store;
  view: View;
  requests: Requests;
  toolResults: ToolResults;
  pause: number;
}

export function createSessionRecord({
  store,
  view,
  requests,
  toolResults,
  pause
}: RecordParts): SessionRecord {
  function show(detail: SessionDetail, patch: Partial<AssistantClientState> = {}): void {
    store.setState({
      ...patch,
      messages: detail.messages,
      usage: usageOf(detail.context) ?? store.getState().usage
    });
    toolResults.fromRecord(detail);
  }

  return {
    show,

    refresh: async sessionId => {
      const { generation } = view;

      try {
        const detail = await requests.readSession(sessionId);

        if (generation === view.generation && store.getState().status === "idle" && !detail.turn_active) {
          show(detail);
        }
      } catch {
        // The view's next read shows it.
      }
    },

    // The session's latest ids settle the common case; when neither names the message — another
    // tab's turn may have followed it — only the record itself can tell, and only its 404 means
    // "never".
    landed: async (sessionId, messageId) => {
      try {
        const detail = await requests.readSession(sessionId);

        if (detail.last_message_id === messageId || detail.turn_message_id === messageId) {
          return true;
        }

        await requests.call<MessageRecord>(`${sessionPath(sessionId)}/messages/${encodeURIComponent(messageId)}`, { method: "GET" });

        return true;
      } catch (error) {
        return error instanceof TransportError && error.status === 404 ? false : null;
      }
    },

    reconcile: async (sessionId, messageId, reduction, generation) => {
      for (let attempt = 0; attempt < RECONCILE_ATTEMPTS; attempt += 1) {
        await sleep(pause);

        if (generation !== view.generation) {
          return "settled";
        }

        try {
          const detail = await requests.readSession(sessionId);

          if (generation !== view.generation) {
            return "settled";
          }

          if (!(detail.turn_active && detail.turn_message_id === messageId)) {
            // This turn is recorded (another may run by now: the watch shows it when it ends).
            show(detail);
          }

          view.observed = detail.turn_active ? detail.turn_message_id : null;

          return detail.turn_active ? "running" : "settled";
        } catch {
          // Unreachable still: read again within the budget.
        }
      }

      if (generation === view.generation) {
        store.setState({ messages: appendNotice(settleInterrupted(reduction), "outcome_unknown").messages });
      }

      return "settled";
    }
  };
}
