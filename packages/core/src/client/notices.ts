// The notices the client raises to the user.

import type { AssistantClientAdapters, AssistantNotice, AssistantNoticeCode } from "../client";
import type { Store } from "./store";

import { TransportError } from "../transport";
import { isolate } from "./isolate";

export interface Notices {
  raise: (notice: AssistantNotice) => void;
  /**
   * Raise what a request's failure means to the user — unless it is the host's to handle.
   */
  fail: (code: AssistantNoticeCode, error: unknown) => void;
  dismiss: () => void;
}

export function createNotices(adapters: AssistantClientAdapters, store: Store): Notices {
  function raise(notice: AssistantNotice): void {
    store.setState({ notice });

    const { notify } = adapters;

    if (notify) {
      isolate(() => notify(notice));
    }
  }

  return {
    raise,

    fail: (code, error) => {
      // An expired authentication is the host's to handle (onUnauthorized saw it).
      if (adapters.onUnauthorized && error instanceof TransportError && error.status === 401) {
        return;
      }

      raise({ code, error });
    },

    dismiss: () => {
      if (store.getState().notice !== null) {
        store.setState({ notice: null });
      }
    }
  };
}
