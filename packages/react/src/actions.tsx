// Per-message actions under a settled assistant reply: copy its prose, and — when the host
// wires `onRetry` — retry. Quiet icon buttons; copying needs the clipboard API, which browsers
// expose only in secure contexts, so the button is absent elsewhere.

import type { UiMessage } from "@coldsmirk/drawboy-core";

import { ActionIcon, Group, Tooltip } from "@mantine/core";
import { useEffect, useState } from "react";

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
  const canCopy = text !== "" && "clipboard" in navigator;

  useEffect(() => {
    if (!copied) {
      return;
    }

    const timer = setTimeout(() => setCopied(false), 1500);

    return () => clearTimeout(timer);
  }, [copied]);

  if (!canCopy && !onRetry) {
    return null;
  }

  return (
    <Group className="drawboy-actions" gap={4}>
      {canCopy
        ? (
            <Tooltip label={copied ? locale.copiedMessage : locale.copyMessage}>
              <ActionIcon
                aria-label={locale.copyMessage}
                color="gray"
                size="sm"
                variant="subtle"
                onClick={() => {
                  navigator.clipboard.writeText(text).then(
                    () => setCopied(true),
                    () => undefined
                  );
                }}
              >
                {copied ? <IconCheck size={14} /> : <IconCopy size={14} />}
              </ActionIcon>
            </Tooltip>
          )
        : null}

      {onRetry
        ? (
            <Tooltip label={locale.retryTurn}>
              <ActionIcon aria-label={locale.retryTurn} color="gray" size="sm" variant="subtle" onClick={onRetry}>
                <IconRefresh size={14} />
              </ActionIcon>
            </Tooltip>
          )
        : null}
    </Group>
  );
}
