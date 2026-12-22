// A turn's stream, read to its end.

import type { AssistantClientAdapters } from "../client";
import type { Frame } from "../protocol";
import type { TurnReduction } from "../reducer";
import type { FrameLog } from "./frame-log";
import type { ObserveFrame } from "./frames";
import type { Store } from "./store";
import type { ToolResults } from "./tool-results";
import type { View } from "./view";

import { parseFrame } from "../protocol";
import { applyFrame, hasEnded } from "../reducer";
import { SseDataParser } from "../sse";
import { isolate } from "./isolate";
import { toolPartOf } from "./tool-part";

/**
 * Read a turn's stream into the view to its end, reporting each new reduction to `track`. Resolves
 * whether the server's `finish` arrived.
 */
export type ReadStream = (
  response: Response,
  reduction: TurnReduction,
  track: (reduction: TurnReduction) => void
) => Promise<boolean>;

export interface StreamParts {
  adapters: AssistantClientAdapters;
  store: Store;
  view: View;
  observe: ObserveFrame;
  frameLog: FrameLog;
  toolResults: ToolResults;
}

export function createStreamReader({
  adapters: { onData },
  store,
  view,
  observe,
  frameLog,
  toolResults
}: StreamParts): ReadStream {
  // Show one frame of the turn, all it changes at once, and tell the host of what the state then holds.
  function take(frame: Frame, reduction: TurnReduction): TurnReduction {
    const next = applyFrame(reduction, frame);

    frameLog.log({
      kind: "frame",
      frame,
      at: Date.now()
    });
    store.batch(() => {
      observe(frame);
      store.setState({ messages: next.messages });
    });

    if (frame.type === "data" && onData) {
      isolate(() => onData(frame));
    }

    const { sessionId } = store.getState();
    const call = "tool_call_id" in frame ? toolPartOf(next.messages, frame.tool_call_id) : undefined;

    if (sessionId !== null && call !== undefined && hasEnded(call)) {
      toolResults.ended(sessionId, call);
    }

    return next;
  }

  return async (response, reduction, track) => {
    const { signal } = view;
    const reader = response.body?.getReader();

    if (!reader) {
      throw new Error("this environment cannot read streaming responses");
    }

    const decoder = new TextDecoder();
    const parser = new SseDataParser();
    let current = reduction;
    let finished = false;

    try {
      while (!finished) {
        const { done, value } = await reader.read();

        if (done) {
          break;
        }

        const payloads = parser.push(decoder.decode(value, { stream: true }));

        for (const payload of payloads) {
          const frame = parseFrame(payload);

          if (frame !== null && !signal.aborted && !finished) {
            current = take(frame, current);
            track(current);
            finished = frame.type === "finish";
          }
        }
      }
    } finally {
      // Whatever ended the read, release the connection.
      await reader.cancel().catch(() => undefined);

      if (!signal.aborted) {
        frameLog.log({
          kind: "end",
          finished,
          at: Date.now()
        });
      }
    }

    return finished;
  };
}
