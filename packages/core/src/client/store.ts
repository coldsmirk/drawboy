// The client's state, told to its subscribers as it changes.

import type { AssistantClientState } from "../client";

import { isolate } from "./isolate";

export const INITIAL_STATE: AssistantClientState = {
  sessionId: null,
  messages: [],
  status: "idle",
  usage: null,
  compacting: false,
  compactingSession: null,
  loadingSession: false,
  pendingInteraction: null,
  answering: false,
  retry: null,
  cancelling: false,
  queue: [],
  draft: { text: "", attachments: [] },
  error: null,
  assistant: null,
  model: null
};

export interface Store {
  getState: () => AssistantClientState;
  setState: (patch: Partial<AssistantClientState>) => void;
  /**
   * Several parts' changes as one: the subscribers see the state once `change` has made them all.
   */
  batch: (change: () => void) => void;
  subscribe: (listener: () => void) => () => void;
  /**
   * Resolves once the state satisfies `condition`.
   */
  until: (condition: () => boolean) => Promise<void>;
}

export function createStore(): Store {
  let state = INITIAL_STATE;
  let told = state;
  let batches = 0;
  const listeners = new Set<() => void>();

  function tell(): void {
    if (batches > 0 || told === state) {
      return;
    }

    told = state;

    for (const listener of listeners) {
      isolate(listener);
    }
  }

  return {
    getState: () => state,

    setState: patch => {
      state = { ...state, ...patch };
      tell();
    },

    batch: change => {
      batches += 1;

      try {
        change();
      } finally {
        batches -= 1;
        tell();
      }
    },

    subscribe: listener => {
      listeners.add(listener);

      return () => {
        listeners.delete(listener);
      };
    },

    until: condition => new Promise(resolve => {
      const check = (): void => {
        if (!condition()) {
          return;
        }

        listeners.delete(check);
        resolve();
      };

      listeners.add(check);
      check();
    })
  };
}
