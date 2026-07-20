// Summarized model reasoning behind a quiet disclosure. While the reasoning itself is streaming
// (`live`) it stays open so the user can watch the model think; the moment the reply body takes
// over it folds away on its own. Manual toggling works at any time — the effect only acts on
// `live` transitions, so it never fights a click.

import { Collapse, Group, Loader, Text, UnstyledButton } from "@mantine/core";
import { useEffect, useState } from "react";

import { useAssistantLocale } from "./context";
import { IconChevronDown, IconChevronRight } from "./icons";

export function Reasoning({ text, live }: { text: string; live: boolean }) {
  const locale = useAssistantLocale();
  const [expanded, setExpanded] = useState(live);

  useEffect(() => {
    setExpanded(live);
  }, [live]);

  return (
    <div className="drawboy-reasoning">
      <UnstyledButton onClick={() => setExpanded(current => !current)}>
        <Group c="dimmed" gap={4} wrap="nowrap">
          {expanded ? <IconChevronDown size={12} /> : <IconChevronRight size={12} />}
          {live ? <Loader size={12} /> : null}

          <Text c="dimmed" size="xs">
            {locale.reasoningLabel}
          </Text>
        </Group>
      </UnstyledButton>

      <Collapse expanded={expanded}>
        <Text c="dimmed" className="drawboy-reasoning-body" mt={4} size="xs">
          {text}
        </Text>
      </Collapse>
    </div>
  );
}
