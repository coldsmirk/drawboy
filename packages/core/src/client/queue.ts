// The messages waiting for the running turn to end.

import type { SendOptions } from "../client";
import type { Store } from "./store";
import type { Turns } from "./turn";

import { nanoid } from "nanoid";

export interface Queue {
  add: (text: string, options: SendOptions) => void;
  /**
   * Send the next queued message, if the view is idle.
   */
  drain: () => void;
  remove: (id: string) => void;
}

export function createQueue(store: Store, turns: Turns): Queue {
  function drain(): void {
    const {
      queue,
      status,
      loadingSession
    } = store.getState();
    const [next, ...rest] = queue;

    if (!next || status !== "idle" || loadingSession) {
      return;
    }

    store.setState({ queue: rest });
    void turns.run(next.text, next.options).then(drain);
  }

  return {
    drain,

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
    }
  };
}
