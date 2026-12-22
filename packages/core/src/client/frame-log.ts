// The log of the frames the view streams.

import type { FrameLogEntry } from "../client";

import { isolate } from "./isolate";

export interface FrameLog {
  log: (entry: FrameLogEntry) => void;
  subscribe: (listener: (entry: FrameLogEntry) => void) => () => void;
}

export function createFrameLog(): FrameLog {
  const listeners = new Set<(entry: FrameLogEntry) => void>();

  return {
    log: entry => {
      for (const listener of listeners) {
        isolate(() => listener(entry));
      }
    },

    subscribe: listener => {
      listeners.add(listener);

      return () => {
        listeners.delete(listener);
      };
    }
  };
}
