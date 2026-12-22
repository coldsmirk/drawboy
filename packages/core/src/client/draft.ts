// What the user is writing, and what goes back into it unsent.

import type { AssistantClient, Draft } from "../client";
import type { Store } from "./store";

const EMPTY: Draft = { text: "", attachments: [] };

export interface Drafts {
  set: AssistantClient["setDraft"];
  /**
   * Take the draft, leaving it empty.
   */
  take: () => Draft;
  /**
   * Put messages that never landed back, in their order, ahead of what is typed.
   */
  giveBack: (messages: Draft[]) => void;
}

// Each message on a line of its own.
function joined(drafts: Draft[]): Draft {
  return {
    text: drafts.map(draft => draft.text).filter(text => text !== "").join("\n"),
    attachments: drafts.flatMap(draft => draft.attachments)
  };
}

export function createDrafts(store: Store): Drafts {
  return {
    set: change => {
      store.setState({ draft: typeof change === "function" ? change(store.getState().draft) : change });
    },

    take: () => {
      const { draft } = store.getState();

      store.setState({ draft: EMPTY });

      return draft;
    },

    giveBack: messages => {
      if (messages.length > 0) {
        store.setState({ draft: joined([...messages, store.getState().draft]) });
      }
    }
  };
}
