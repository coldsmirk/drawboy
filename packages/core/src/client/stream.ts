// A turn's stream, read to its end.

import type { TurnReduction } from "../reducer";
import type { FrameLog } from "./frame-log";
import type { ObserveFrame } from "./frames";
import type { Store } from "./store";
import type { ToolResults } from "./tool-results";
import type { View } from "./view";

import { parseFrame } from "../protocol";
import { applyFrame } from "../reducer";
import { SseDataParser } from "../sse";

/**
 * Read a turn's stream to its end, reporting each new reduction to `track`. Resolves whether the
 * server's `finish` arrived.
 */
export type ReadStream = (
  response: Response,
  reduction: TurnReduction,
  generation: number,
  track: (reduction: TurnReduction) => void
) => Promise<boolean>;

export interface StreamParts {
  store: Store;
  view: View;
  observe: ObserveFrame;
  frameLog: FrameLog;
  toolResults: ToolResults;
}

export function createStreamReader({
  store,
  view,
  observe,
  frameLog,
  toolResults
}: StreamParts): ReadStream {
  return async (response, reduction, generation, track) => {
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

          if (frame !== null && generation === view.generation && !finished) {
            frameLog.log({
              kind: "frame",
              frame,
              at: Date.now()
            });
            observe(frame);
            current = applyFrame(current, frame);
            track(current);
            store.setState({ messages: current.messages });
            toolResults.fromFrame(store.getState().sessionId, frame, current.messages);
            finished = frame.type === "finish";
          }
        }
      }
    } finally {
      // Whatever ended the read, release the connection.
      await reader.cancel().catch(() => undefined);

      if (generation === view.generation) {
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
