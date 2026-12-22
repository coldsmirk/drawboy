// What the host is told of each tool call's end, once.

import type { AssistantClientAdapters } from "../client";
import type { SessionDetail, ToolPart } from "../protocol";

import { endedCalls } from "../reducer";
import { isolate } from "./isolate";

export interface ToolResults {
  /**
   * A call of the conversation ended.
   */
  ended: (sessionId: string, call: ToolPart) => void;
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
function heardKey(sessionId: string, call: ToolPart): string {
  return JSON.stringify([sessionId, call.tool_call_id]);
}

export function createToolResults({ onToolResult }: AssistantClientAdapters): ToolResults {
  // The calls whose end is no news: told to the host, or ended when their conversation was opened.
  const heard = new Set<string>();

  // Tell the host of a call's end, unless it has heard of it.
  function ended(sessionId: string, call: ToolPart): void {
    const key = heardKey(sessionId, call);

    if (onToolResult && !heard.has(key)) {
      heard.add(key);
      isolate(() => onToolResult(call));
    }
  }

  return {
    ended,

    fromRecord: detail => {
      for (const call of endedCalls(detail)) {
        ended(detail.id, call);
      }
    },

    passOver: detail => {
      for (const call of endedCalls(detail)) {
        heard.add(heardKey(detail.id, call));
      }
    }
  };
}
