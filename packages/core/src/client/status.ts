// What a turn can run on, as the server reports it.

import type { AssistantStatus } from "../protocol";
import type { Requests } from "./requests";
import type { Store } from "./store";

import { TransportError } from "../transport";

/**
 * A refusal naming a model the server no longer offers: the status the view chose from is stale.
 */
export function modelUnavailable(error: unknown): boolean {
  return error instanceof TransportError && error.code === "model_unavailable";
}

export interface Status {
  /**
   * Read the server's status into the state; rejects where it cannot be read.
   */
  load: () => Promise<AssistantStatus>;
  /**
   * Read the server's status into the state; `null` when it could not be read.
   */
  read: () => Promise<AssistantStatus | null>;
  /**
   * Pick the model the view's next turns run on.
   */
  choose: (id: string | null) => void;
}

export function createStatus(store: Store, requests: Requests): Status {
  async function load(): Promise<AssistantStatus> {
    const report = await requests.call<AssistantStatus>("/status", { method: "GET" });

    store.setState({ assistant: report });

    return report;
  }

  return {
    load,

    read: async () => {
      try {
        return await load();
      } catch {
        return null;
      }
    },

    choose: id => {
      if (id !== store.getState().model) {
        store.setState({ model: id });
      }
    }
  };
}
