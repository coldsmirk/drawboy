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

// A tool's `data` part, told to the host besides its place in the transcript.
function tellData({ onData }: AssistantClientAdapters, frame: Extract<Frame, { type: "data" }>): void {
  if (onData) {
    isolate(() => onData({
      toolCallId: frame.tool_call_id,
      dataType: frame.data_type,
      payload: frame.payload
    }));
  }
}

export function createFrameObserver({
  adapters,
  store,
  view,
  cards,
  stop
}: FrameParts): ObserveFrame {
  // The server started the turn: it names the session it runs in.
  function started(sessionId: string): void {
    const { running } = view;

    if (running) {
      running.started = true;
      running.sessionId = sessionId;

      if (running.cancelled) {
        // A stop pressed before the server started the turn: now it has a name.
        clearTimeout(running.grace);
        void stop.deliver(running, sessionId, running.messageId);
      }
    }

    store.setState({ status: "streaming", sessionId });
  }

  return frame => {
    switch (frame.type) {
      case "turn_start": {
        started(frame.session_id);
        break;
      }

      case "usage": {
        store.setState({
          usage: {
            used: frame.used,
            max: frame.max,
            source: frame.source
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
        store.setState({
          retry: {
            attempt: frame.attempt,
            maxAttempts: frame.max_attempts,
            delayMs: frame.delay_ms,
            code: frame.code
          }
        });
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
        cards.resolved(frame);
        break;
      }

      case "data": {
        tellData(adapters, frame);
        break;
      }

      default: {
        break;
      }
    }
  };
}
