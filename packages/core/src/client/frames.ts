// What a frame of the streamed turn changes besides the messages.

import type { AssistantClientAdapters } from "../client";
import type { Frame } from "../protocol";
import type { Cards } from "./cards";
import type { Stop } from "./stop";
import type { Store } from "./store";
import type { View } from "./view";

import { isolate } from "./isolate";

export type ObserveFrame = (frame: Frame) => void;

export interface FrameParts {
  adapters: AssistantClientAdapters;
  store: Store;
  view: View;
  cards: Cards;
  stop: Stop;
}

export function createFrameObserver({
  adapters: { onData },
  store,
  view,
  cards,
  stop
}: FrameParts): ObserveFrame {
  // The server started the turn: it names the session it runs in, and a stop asked before has a
  // turn to stop.
  function started(sessionId: string): void {
    const { running } = view;

    store.setState({ status: "streaming", sessionId });

    if (running) {
      clearTimeout(running.grace);
      running.started = true;
      running.sessionId = sessionId;
      running.landed();
      void stop.deliver(running);
    }
  }

  return frame => {
    switch (frame.type) {
      case "turn_start": {
        started(frame.session_id);
        break;
      }

      case "usage": {
        const {
          used,
          max,
          source
        } = frame;

        store.setState({
          usage: {
            used,
            max,
            source
          }
        });
        break;
      }

      case "compaction_start": {
        store.setState({ compacting: true });
        break;
      }

      case "compaction_end": {
        store.setState({ compacting: false });
        break;
      }

      case "retry": {
        const { type: _type, ...retry } = frame;

        store.setState({ retry });
        break;
      }

      case "step_start": {
        if (store.getState().retry) {
          store.setState({ retry: null });
        }

        break;
      }

      case "interaction_request": {
        cards.requested(frame);
        break;
      }

      case "interaction_resolved": {
        cards.resolved(frame.interaction_id);
        break;
      }

      case "data": {
        if (onData) {
          isolate(() => onData(frame));
        }

        break;
      }

      default: {
        break;
      }
    }
  };
}
