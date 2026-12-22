// The messages waiting for the running turn to end.

import type { QueuedMessage, SendOptions } from "../client";
import type { Store } from "./store";

import { nanoid } from "nanoid";

export interface Queue {
  add: (text: string, options: SendOptions) => void;
  remove: (id: string) => void;
  /**
   * The next message, taken off the queue; `null` where none waits, or the view cannot send yet.
   */
  next: () => QueuedMessage | null;
  /**
   * Take every message off the queue.
   */
  withdraw: () => QueuedMessage[];
}

export function createQueue(store: Store): Queue {
  return {
    add: (text, options) => {
      store.setState({
        queue: [
          ...store.getState().queue,
          {
            id: nanoid(),
            text,
            options
          }
        ]
      });
    },

    remove: id => {
      store.setState({ queue: store.getState().queue.filter(message => message.id !== id) });
    },

    next: () => {
      const {
        queue,
        status,
        loadingSession
      } = store.getState();
      const [next, ...rest] = queue;

      if (!next || status !== "idle" || loadingSession) {
        return null;
      }

      store.setState({ queue: rest });

      return next;
    },

    withdraw: () => {
      const { queue } = store.getState();

      if (queue.length > 0) {
        store.setState({ queue: [] });
      }

      return queue;
    }
  };
}

/**
 * A message's words and images, as the draft holds them.
 */
export function draftOf({ text, options }: Pick<QueuedMessage, "options" | "text">) {
  return { text, attachments: options.attachments ?? [] };
}
