// The conversation the view shows.

import type { AssistantClientState } from "../client";
import type { SessionDetail } from "../protocol";
import type { Notices } from "./notices";
import type { Queue } from "./queue";
import type { SessionCache } from "./session-cache";
import type { Store } from "./store";
import type { ToolResults } from "./tool-results";
import type { View } from "./view";
import type { Watch } from "./watch";

import { INITIAL_STATE } from "./store";
import { usageOf } from "./usage";

export interface Navigation {
  /**
   * An empty view for a new conversation.
   */
  begin: () => void;
  /**
   * Load a stored conversation into the view.
   */
  open: (id: string) => Promise<void>;
}

export interface NavigationParts {
  store: Store;
  view: View;
  cache: SessionCache;
  notices: Notices;
  queue: Queue;
  watch: Watch;
  toolResults: ToolResults;
}

// A fresh view, keeping what outlives views (the status, the model picked): what was queued in
// the old one goes back to the user rather than out into the new one.
function freshView(state: AssistantClientState): AssistantClientState {
  return {
    ...INITIAL_STATE,
    compactingSession: state.compactingSession,
    assistant: state.assistant,
    model: state.model,
    handedBack: [...state.handedBack, ...state.queue]
  };
}

// Put a loaded conversation in the view; returns the view's generation as it took it.
function show({
  store,
  view,
  toolResults
}: NavigationParts, detail: SessionDetail): number {
  // The view's own conversation read again: what ended since is news. Another's calls that
  // ended before it was opened are not.
  const readAgain = detail.id === store.getState().sessionId;

  view.leave();

  if (!readAgain) {
    toolResults.passOver(detail);
  }

  const { generation } = view;

  view.observed = detail.turn_active ? detail.turn_message_id : null;

  // The conversation goes on with the model it last ran on, while that one is offered (the
  // status may not be read yet: the send finds out).
  const resumed = detail.model !== null && (store.getState().assistant?.models.some(choice => choice.id === detail.model) ?? true);

  store.setState({
    ...freshView(store.getState()),
    sessionId: detail.id,
    messages: detail.messages,
    usage: usageOf(detail.context),
    status: detail.turn_active ? "observing" : "idle",
    model: (resumed ? detail : store.getState()).model
  });

  if (readAgain) {
    toolResults.fromRecord(detail);
  }

  return generation;
}

export function createNavigation(parts: NavigationParts): Navigation {
  const {
    store,
    view,
    cache,
    notices,
    queue,
    watch
  } = parts;
  // Bumped by every session opening, so a slower one cannot land over a later one.
  let openings = 0;

  return {
    begin: () => {
      view.leave();
      store.setState(freshView(store.getState()));
    },

    open: async id => {
      if (id === store.getState().sessionId && store.getState().status !== "idle") {
        // The view already shows this session live.
        return;
      }

      // The view stays whole — its stream, its card, its queue — until the conversation to show
      // has loaded: a load that fails leaves the user where they were.
      const opening = ++openings;
      const { generation } = view;

      store.setState({ loadingSession: true });

      let detail: SessionDetail;

      try {
        detail = await cache.read(id);
      } catch (error) {
        if (opening === openings && generation === view.generation) {
          store.setState({ loadingSession: false });
          notices.fail("session_load_failed", error);
          // What waited while the view was loading goes out after all.
          queue.drain();
        }

        return;
      }

      if (opening !== openings || generation !== view.generation) {
        return;
      }

      const opened = show(parts, detail);

      if (detail.turn_active) {
        await watch.run(detail.id, opened);
        queue.drain();
      }
    }
  };
}
