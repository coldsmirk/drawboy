// The conversation the view shows.

import type { AssistantClient, AssistantClientState } from "../client";
import type { SessionDetail } from "../protocol";
import type { Cards } from "./cards";
import type { Drafts } from "./draft";
import type { Errors } from "./errors";
import type { Queue } from "./queue";
import type { SessionRecord } from "./record";
import type { Requests } from "./requests";
import type { Store } from "./store";
import type { ToolResults } from "./tool-results";
import type { View } from "./view";
import type { Watch } from "./watch";

import { TransportError } from "../transport";
import { draftOf } from "./queue";

export interface Navigation {
  /**
   * An empty view for a new conversation.
   */
  begin: () => void;
  /**
   * Load a stored conversation into the view.
   */
  open: AssistantClient["openSession"];
}

export interface NavigationParts {
  store: Store;
  view: View;
  requests: Requests;
  errors: Errors;
  drafts: Drafts;
  queue: Queue;
  cards: Cards;
  watch: Watch;
  record: SessionRecord;
  toolResults: ToolResults;
  /**
   * Sends what waited while the view could not send.
   */
  drain: () => void;
}

export function createNavigation({
  store,
  view,
  requests,
  errors,
  drafts,
  queue,
  cards,
  watch,
  record,
  toolResults,
  drain
}: NavigationParts): Navigation {
  // The conversation loading into the view; the last one asked for alone stands.
  let loading: { id: string } | null = null;

  // Leave the view for another that shows `next`. What was queued in the old one goes back to the
  // user rather than out into the new one; the status, the model picked and the draft stay.
  function leaveFor(next: Pick<AssistantClientState, "messages" | "sessionId"> & Partial<AssistantClientState>): void {
    loading = null;
    view.leave();
    drafts.giveBack(queue.withdraw().map(message => draftOf(message)));
    cards.clear();
    errors.clear();
    store.setState({
      status: "idle",
      usage: null,
      compacting: false,
      loadingSession: false,
      retry: null,
      cancelling: false,
      ...next
    });
  }

  // Call off the conversation that is loading, for the one on view.
  function stay(): void {
    if (loading === null) {
      return;
    }

    loading = null;
    store.setState({ loadingSession: false });
    // What waited while it loaded goes out.
    drain();
  }

  // Watch the turn the conversation on view was opened in the middle of.
  async function watchOpened(sessionId: string): Promise<void> {
    if (await watch.run(sessionId) === "gone") {
      store.setState({ status: "idle", cancelling: false });
    }

    drain();
  }

  // Put a loaded conversation in the view.
  function show(detail: SessionDetail): void {
    const {
      assistant,
      model,
      sessionId
    } = store.getState();
    // The view's own conversation read again: what ended since is news. Another's calls that
    // ended before it was opened are not.
    const readAgain = detail.id === sessionId;
    // The conversation goes on with the model it last ran on, while that one is offered (the
    // status may not be read yet: the send finds out).
    const resumed = detail.model !== null && (assistant?.models.some(choice => choice.id === detail.model) ?? true);

    if (!readAgain) {
      toolResults.passOver(detail);
    }

    store.batch(() => {
      leaveFor({
        sessionId: detail.id,
        messages: detail.messages,
        status: detail.turn_active ? "observing" : "idle",
        model: resumed ? detail.model : model
      });
      record.show(detail);
    });

    if (detail.turn_active) {
      view.observe(detail.turn_message_id);
      void watchOpened(detail.id);
    }
  }

  return {
    begin: () => {
      store.batch(() => {
        leaveFor({ sessionId: null, messages: [] });
      });
    },

    open: async id => {
      const { sessionId, status } = store.getState();

      if (id === sessionId && (status !== "idle" || (loading !== null && loading.id !== id))) {
        // The view shows this conversation already, live where a turn of it runs.
        stay();

        return "opened";
      }

      // The view stays whole — its stream, its card, its queue — until the conversation to show
      // has loaded: a load that fails leaves the user where they were.
      const opening = { id };

      loading = opening;
      store.setState({ loadingSession: true });

      try {
        const detail = await requests.readSession(id);

        if (loading !== opening) {
          return "superseded";
        }

        show(detail);

        return "opened";
      } catch (error) {
        if (loading !== opening) {
          return "superseded";
        }

        errors.fail("session_load_failed", error);
        stay();

        return error instanceof TransportError && error.status === 404 ? "not_found" : "failed";
      }
    }
  };
}
