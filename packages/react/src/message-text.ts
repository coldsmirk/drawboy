// The prose of an assistant message, as one copies it.

import type { UiMessage } from "@coldsmirk/drawboy-core";

/**
 * The copyable prose of one assistant message (text parts joined; tools/reasoning excluded).
 */
export function messageText(message: UiMessage): string {
  if (message.role !== "assistant") {
    return "";
  }

  return message.parts
    .filter(part => part.type === "text")
    .map(part => part.text)
    .join("\n\n");
}
