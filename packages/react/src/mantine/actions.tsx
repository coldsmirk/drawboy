// What can be done with a settled assistant reply: copy its prose, as it was shown. A quiet icon
// button; copying needs the clipboard API, which browsers expose only in secure contexts, so it is
// absent elsewhere.

import type { UiMessage } from "@coldsmirk/drawboy-core";

import { ActionIcon, Group, Tooltip } from "@mantine/core";
import { useEffect, useState } from "react";

import { useAssistantLocale, useAssistantUi } from "../context";
import { IconCheck, IconCopy } from "../icons";
import { messageText } from "../message-text";
import { shownMessage } from "../shown-message";

export function Actions({ message }: { message: UiMessage }) {
  const locale = useAssistantLocale();
  const [copied, setCopied] = useState(false);
  const text = messageText(shownMessage(message, useAssistantUi()));

  useEffect(() => {
    if (!copied) {
      return;
    }

    const timer = setTimeout(() => setCopied(false), 1500);

    return () => clearTimeout(timer);
  }, [copied]);

  if (text === "" || !("clipboard" in navigator)) {
    return null;
  }

  return (
    <Group className="drawboy-actions" gap={4}>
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
    </Group>
  );
}
