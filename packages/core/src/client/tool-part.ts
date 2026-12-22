// The tool part a call id names among a view's messages.

import type { UiMessage } from "../protocol";
import type { ToolPart } from "../reducer";

// Searched from the newest message back: the part a settled call's frame addresses.
export function toolPartOf(messages: UiMessage[], toolCallId: string): ToolPart | undefined {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];

    if (message?.role === "assistant") {
      const part = message.parts.findLast(candidate => candidate.type === "tool" && candidate.tool_call_id === toolCallId);

      if (part?.type === "tool") {
        return part;
      }
    }
  }

  return undefined;
}
