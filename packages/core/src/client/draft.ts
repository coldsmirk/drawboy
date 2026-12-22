// What is handed back to the user's draft, unsent.

import type { QueuedMessage } from "../client";
import type { Store } from "./store";

import { nanoid } from "nanoid";

export interface Draft {
  /**
   * Hand messages back to the user (the composer restores them).
   */
  handBack: (messages: QueuedMessage[]) => void;
  /**
   * Collect them, leaving none.
   */
  take: () => QueuedMessage[];
  /**
   * Put words of the host's in the draft.
   */
  fill: (text: string) => void;
}

export function createDraft(store: Store): Draft {
  function handBack(messages: QueuedMessage[]): void {
    if (messages.length > 0) {
      store.setState({ handedBack: [...store.getState().handedBack, ...messages] });
    }
  }

  return {
    handBack,

    take: () => {
      const { handedBack } = store.getState();

      if (handedBack.length > 0) {
        store.setState({ handedBack: [] });
      }

      return handedBack;
    },

    fill: text => {
      if (text.trim() !== "") {
        handBack([
          {
            id: nanoid(),
            text,
            options: {}
          }
        ]);
      }
    }
  };
}
