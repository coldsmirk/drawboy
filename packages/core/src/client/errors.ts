// What the client's requests meet, told to the user and the host.

import type { AssistantClientAdapters, AssistantErrorCode } from "../client";
import type { Store } from "./store";

import { TransportError } from "../transport";
import { isolate } from "./isolate";

export interface Errors {
  raise: (code: AssistantErrorCode, cause?: unknown) => void;
  /**
   * Raise what a request's failure means to the user — unless it is the host's to handle.
   */
  fail: (code: AssistantErrorCode, cause: unknown) => void;
  clear: () => void;
}

export function createErrors({ onError, onUnauthorized }: AssistantClientAdapters, store: Store): Errors {
  function raise(code: AssistantErrorCode, cause?: unknown): void {
    const error = cause === undefined ? { code } : { code, cause };

    store.setState({ error });

    if (onError) {
      isolate(() => onError(error));
    }
  }

  return {
    raise,

    fail: (code, cause) => {
      // An expired authentication is the host's to handle (onUnauthorized saw it).
      if (onUnauthorized && cause instanceof TransportError && cause.status === 401) {
        return;
      }

      raise(code, cause);
    },

    clear: () => {
      if (store.getState().error !== null) {
        store.setState({ error: null });
      }
    }
  };
}
