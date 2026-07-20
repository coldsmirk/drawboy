// Per-message actions: copy the assistant's prose; retry re-sends the last user message. Quiet
// icon buttons under the message, shown by the formed panel on settled assistant messages.

import type { UiMessage } from "@coldsmirk/drawboy-core";

import { ActionIcon, Group, Tooltip } from "@mantine/core";
import { useState } from "react";

import { useAssistantLocale } from "./context";
import { IconCheck, IconCopy, IconRefresh } from "./icons";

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

export function Actions({ message, onRetry }: { message: UiMessage; onRetry?: () => void }) {
  const locale = useAssistantLocale();
  const [copied, setCopied] = useState(false);
  const text = messageText(message);

  if (text === "" && !onRetry) {
    return null;
  }

  return (
    <Group className="drawboy-actions" gap={4}>
      {text === ""
        ? null
        : (
            <Tooltip label={copied ? locale.copiedMessage : locale.copyMessage}>
              <ActionIcon
                aria-label={locale.copyMessage}
                size="sm"
                variant="subtle"
                onClick={() => {
                  void navigator.clipboard.writeText(text).then(() => {
                    setCopied(true);
                    setTimeout(() => setCopied(false), 1500);
                  });
                }}
              >
                {copied ? <IconCheck size={14} /> : <IconCopy size={14} />}
              </ActionIcon>
            </Tooltip>
          )}

      {onRetry
        ? (
            <Tooltip label={locale.retryTurn}>
              <ActionIcon aria-label={locale.retryTurn} size="sm" variant="subtle" onClick={onRetry}>
                <IconRefresh size={14} />
              </ActionIcon>
            </Tooltip>
          )
        : null}
    </Group>
  );
}
