// A fold of the open conversation's context, at the user's word.

import type { CompactRequest, CompactResponse, UiMessage } from "../protocol";
import type { Notices } from "./notices";
import type { SessionRecord } from "./record";
import type { Requests } from "./requests";
import type { SessionCache } from "./session-cache";
import type { Status } from "./status";
import type { Store } from "./store";
import type { View } from "./view";

import { currentModel } from "../client";
import { sessionPath } from "./requests";
import { modelUnavailable } from "./status";
import { usageOf } from "./usage";

export interface Compaction {
  run: () => Promise<void>;
}

export interface CompactionParts {
  store: Store;
  view: View;
  requests: Requests;
  notices: Notices;
  cache: SessionCache;
  record: SessionRecord;
  status: Status;
}

// The seam the fold leaves in the conversation, or the notice that it folded nothing.
function showFold({ store, notices }: CompactionParts, result: CompactResponse): void {
  if (!result.compacted || result.mode === null) {
    notices.raise({ code: "compact_noop" });

    return;
  }

  const seam: UiMessage = result.memo === null
    ? { role: "compaction", mode: result.mode }
    : {
        role: "compaction",
        mode: result.mode,
        memo: result.memo
      };
  const { messages, usage } = store.getState();

  store.setState({
    messages: [...messages, seam],
    usage: usageOf(result.context) ?? usage
  });
}

export function createCompaction(parts: CompactionParts): Compaction {
  const {
    store,
    view,
    requests,
    notices,
    cache,
    record,
    status
  } = parts;

  return {
    run: async () => {
      const {
        sessionId,
        status: turnStatus,
        compactingSession,
        loadingSession
      } = store.getState();

      if (sessionId === null || turnStatus !== "idle" || compactingSession !== null || loadingSession) {
        return;
      }

      store.setState({ compactingSession: sessionId });

      // The fold is sized for the model the next turn runs on.
      const model = currentModel(store.getState())?.id;
      const { generation } = view;

      try {
        const result = await requests.call<CompactResponse>(
          `${sessionPath(sessionId)}/compact`,
          { method: "POST", body: model === undefined ? undefined : { model } satisfies CompactRequest }
        );

        cache.invalidate(sessionId);

        if (generation !== view.generation) {
          // The view was left meanwhile. One showing this session again may have read the fold
          // already: it reads the server's record rather than adding the seam a second time.
          if (store.getState().sessionId === sessionId) {
            await record.refresh(sessionId);
          }

          return;
        }

        showFold(parts, result);
      } catch (error) {
        if (store.getState().sessionId === sessionId) {
          notices.fail(modelUnavailable(error) ? "model_unavailable" : "compact_failed", error);
        }

        if (modelUnavailable(error)) {
          void status.read();
        }
      } finally {
        if (store.getState().compactingSession === sessionId) {
          store.setState({ compactingSession: null });
        }
      }
    }
  };
}
