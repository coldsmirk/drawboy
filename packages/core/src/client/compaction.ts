// A fold of the open conversation's context, at the user's word.

import type { AssistantClient } from "../client";
import type { CompactRequest, CompactResponse, UiMessage } from "../protocol";
import type { TellChanged } from "./changes";
import type { Errors } from "./errors";
import type { SessionRecord } from "./record";
import type { Requests } from "./requests";
import type { Status } from "./status";
import type { Store } from "./store";
import type { View } from "./view";

import { currentModel } from "../client";
import { TransportError } from "../transport";
import { sessionPath } from "./requests";
import { modelUnavailable } from "./status";
import { usageOf } from "./usage";

export interface Compaction {
  run: AssistantClient["compactSession"];
}

export interface CompactionParts {
  store: Store;
  view: View;
  requests: Requests;
  errors: Errors;
  record: SessionRecord;
  status: Status;
  tellChanged: TellChanged;
}

// The seam a fold leaves in the conversation.
function seamOf({ mode, memo }: CompactResponse): UiMessage {
  return {
    role: "compaction",
    mode: mode ?? "truncate",
    ...memo !== null && { memo }
  };
}

export function createCompaction({
  store,
  view,
  requests,
  errors,
  record,
  status,
  tellChanged
}: CompactionParts): Compaction {
  // Show what the fold made of the conversation `sessionId`.
  async function showFold(sessionId: string, result: CompactResponse, left: boolean): Promise<void> {
    if (!left) {
      const { messages, usage } = store.getState();

      store.setState({
        messages: [...messages, seamOf(result)],
        usage: usageOf(result.context) ?? usage
      });
    } else if (store.getState().sessionId === sessionId) {
      // The view was left meanwhile, and this one shows the conversation again: it may have read the
      // fold already, so it reads the server's record rather than adding the seam a second time.
      await record.refresh(sessionId);
    }
  }

  return {
    run: async (options = {}) => {
      const {
        sessionId,
        status: turnStatus,
        compactingSession,
        loadingSession
      } = store.getState();

      if (turnStatus !== "idle" || compactingSession !== null || loadingSession) {
        return "busy";
      }

      if (sessionId === null) {
        return "unchanged";
      }

      store.setState({ compactingSession: sessionId });

      // The fold is sized for the model the next turn runs on.
      const model = options.model ?? currentModel(store.getState())?.id;
      const { signal } = view;

      const body: CompactRequest = {
        ...model !== undefined && { model },
        ...options.context !== undefined && { context: options.context }
      };

      try {
        const result = await requests.call<CompactResponse>(
          `${sessionPath(sessionId)}/compact`,
          { method: "POST", body }
        );

        if (!result.compacted) {
          return "unchanged";
        }

        tellChanged(sessionId);
        await showFold(sessionId, result, signal.aborted);

        return "compacted";
      } catch (error) {
        if (store.getState().sessionId === sessionId) {
          errors.fail(modelUnavailable(error) ? "model_unavailable" : "compact_failed", error);
        }

        if (modelUnavailable(error)) {
          void status.read();
        }

        return error instanceof TransportError && error.code === "session_busy" ? "busy" : "failed";
      } finally {
        if (store.getState().compactingSession === sessionId) {
          store.setState({ compactingSession: null });
        }
      }
    }
  };
}
