// Summarized model reasoning behind a quiet disclosure. While the reasoning is streaming
// (`live`) it stays open as a shimmering label over a height-capped, tail-following window —
// the user watches the newest thought without a long think shoving the transcript around. The
// moment the reply body takes over it folds away on its own. Manual toggling works at any time
// — the effect only acts on `live` transitions, so it never fights a click.

import { Collapse, Group, ScrollArea, Text, UnstyledButton } from "@mantine/core";
import clsx from "clsx";
import { useEffect, useId, useRef, useState } from "react";

import { useAssistantLocale } from "./context";
import { IconBrain, IconChevronRight } from "./icons";

/**
 * The live window's height cap (px): a paragraph of thinking, small enough to keep the
 * streaming transcript stable. Uncapped once settled — re-expanding shows the full text.
 */
const LIVE_WINDOW = 180;

export function Reasoning({ text, live }: { text: string; live: boolean }) {
  const locale = useAssistantLocale();
  const [expanded, setExpanded] = useState(live);
  const viewport = useRef<HTMLDivElement>(null);
  const bodyId = useId();

  useEffect(() => {
    setExpanded(live);
  }, [live]);

  // Tail-follow: the capped live window tracks the newest thought as it streams in.
  useEffect(() => {
    if (live) {
      viewport.current?.scrollTo({ top: viewport.current.scrollHeight });
    }
  }, [live, text]);

  return (
    <div className="drawboy-reasoning">
      <UnstyledButton
        aria-controls={bodyId}
        aria-expanded={expanded}
        onClick={() => setExpanded(current => !current)}
      >
        <Group c="dimmed" gap={4} wrap="nowrap">
          <IconChevronRight
            className={clsx("drawboy-chevron", expanded && "drawboy-chevron-open")}
            size={12}
          />

          <IconBrain className="drawboy-shrink0" size={13} />

          {live
            ? (
                <Text className="drawboy-reasoning-live-label" size="xs">
                  {locale.thinking}
                </Text>
              )
            : (
                <Text c="dimmed" size="xs">
                  {locale.reasoningLabel}
                </Text>
              )}
        </Group>
      </UnstyledButton>

      <Collapse expanded={expanded} id={bodyId} keepMounted={false}>
        <ScrollArea.Autosize
          className="drawboy-reasoning-window"
          mah={live ? LIVE_WINDOW : undefined}
          mt={4}
          viewportRef={viewport}
        >
          <Text c="dimmed" className="drawboy-reasoning-body" size="xs">
            {text}
          </Text>
        </ScrollArea.Autosize>
      </Collapse>
    </div>
  );
}
