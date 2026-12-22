// The server's record of the view's conversation, read back where no stream says it.

import type { AssistantClientState } from "../client";
import type { MessageRecord, SessionDetail } from "../protocol";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { ToolResults } from "./tool-results";
import type { View } from "./view";

import { TransportError } from "../transport";
import { sessionPath } from "./requests";
import { usageOf } from "./usage";

/**
 * What a conversation's record says of a message sent to it. `"recorded"`: it landed. `"held"`: it
 * holds the conversation while the host is asked what its turn runs with, which says that the turn
 * may start, not that it did. `"absent"`: it never landed.
 */
export type Standing = "recorded" | "held" | "absent";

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
   * What `detail`, just read, says of the message; asks the server where it does not. Rejects where
   * the server cannot say.
   */
  standing: (detail: SessionDetail, messageId: string) => Promise<Standing>;
}

export interface RecordParts {
  store: Store;
  view: View;
  requests: Requests;
  toolResults: ToolResults;
}

export function createSessionRecord({
  store,
  view,
  requests,
  toolResults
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
      const { signal } = view;

      try {
        const detail = await requests.readSession(sessionId);

        if (!signal.aborted && store.getState().status === "idle" && !detail.turn_active) {
          show(detail);
        }
      } catch {
        // The view's next read shows it.
      }
    },

    // The session's latest ids settle the common case; when neither names the message — another
    // tab's turn may have followed it — only the record itself can tell, and only its 404 means
    // "never".
    standing: async (detail, messageId) => {
      if (detail.last_message_id === messageId) {
        return "recorded";
      }

      if (detail.turn_active && detail.turn_message_id === messageId) {
        return "held";
      }

      try {
        await requests.call<MessageRecord>(`${sessionPath(detail.id)}/messages/${encodeURIComponent(messageId)}`, { method: "GET" });

        return "recorded";
      } catch (error) {
        if (error instanceof TransportError && error.status === 404) {
          return "absent";
        }

        throw error;
      }
    }
  };
}
