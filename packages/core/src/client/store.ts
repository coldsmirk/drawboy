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
  handedBack: [],
  notice: null,
  assistant: null,
  model: null
};

export interface Store {
  getState: () => AssistantClientState;
  setState: (patch: Partial<AssistantClientState>) => void;
  subscribe: (listener: () => void) => () => void;
  /**
   * Resolves once the state satisfies `condition`.
   */
  until: (condition: () => boolean) => Promise<void>;
}

export function createStore(): Store {
  let state = INITIAL_STATE;
  const listeners = new Set<() => void>();

  return {
    getState: () => state,

    setState: patch => {
      state = { ...state, ...patch };

      for (const listener of listeners) {
        isolate(listener);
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
