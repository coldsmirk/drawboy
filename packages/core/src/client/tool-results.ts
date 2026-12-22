// What the host is told of each tool call's end, once.

import type { AssistantClientAdapters, ToolResult } from "../client";
import type { Frame, SessionDetail, ToolState, UiMessage } from "../protocol";

import { endedCalls } from "../reducer";
import { isolate } from "./isolate";
import { toolPartOf } from "./tool-part";

export interface ToolResults {
  /**
   * A call's end as its frame says it, reported with the input it ran on.
   */
  fromFrame: (sessionId: string | null, frame: Frame, messages: UiMessage[]) => void;
  /**
   * Every call the server's record shows ended.
   */
  fromRecord: (detail: SessionDetail) => void;
  /**
   * Take every call the record shows ended for no news.
   */
  passOver: (detail: SessionDetail) => void;
}

// What the host has heard of is kept by conversation: a call's id is unique within one.
function heardKey(sessionId: string, toolCallId: string): string {
  return JSON.stringify([sessionId, toolCallId]);
}

// The state a frame says its call ended in; `null` when it says of none.
function settledState(frame: Frame): ToolState | null {
  switch (frame.type) {
    case "tool_output_available": {
      return "output_available";
    }

    case "tool_output_error": {
      return "output_error";
    }

    case "tool_output_denied": {
      return "output_denied";
    }

    case "tool_output_unknown": {
      return "output_unknown";
    }

    case "tool_output_interrupted": {
      return "interrupted";
    }

    default: {
      return null;
    }
  }
}

export function createToolResults(adapters: AssistantClientAdapters): ToolResults {
  // The calls whose end is no news: told to the host, or ended when their conversation was opened.
  const heard = new Set<string>();

  // Tell the host of a call's end, unless it has heard of it.
  function report(sessionId: string, result: ToolResult): void {
    const { onToolResult } = adapters;
    const key = heardKey(sessionId, result.toolCallId);

    if (onToolResult && !heard.has(key)) {
      heard.add(key);
      isolate(() => onToolResult(result));
    }
  }

  return {
    fromFrame: (sessionId, frame, messages) => {
      const settled = settledState(frame);

      if (sessionId === null || settled === null || !("summary" in frame)) {
        return;
      }

      report(sessionId, {
        toolCallId: frame.id,
        name: frame.name,
        input: toolPartOf(messages, frame.id)?.input ?? null,
        state: settled,
        summary: frame.summary
      });
    },

    fromRecord: detail => {
      for (const part of endedCalls(detail)) {
        report(detail.id, {
          toolCallId: part.tool_call_id,
          name: part.name,
          input: part.input,
          state: part.state,
          summary: part.summary ?? ""
        });
      }
    },

    passOver: detail => {
      for (const part of endedCalls(detail)) {
        heard.add(heardKey(detail.id, part.tool_call_id));
      }
    }
  };
}
