// The compaction seam: a quiet centered divider where earlier context was folded — into a
// summary (its memo a press away) or by truncation (nothing to show).

import type { CompactionMode } from "@coldsmirk/drawboy-core";

import { Collapse, Group, Text, UnstyledButton } from "@mantine/core";
import { useId } from "react";

import { useAssistantLocale } from "../context";
import { IconCompress } from "../icons";
import { useViewState } from "../view-state";

export function CompactionMarker({ mode, memo }: { mode: CompactionMode; memo?: string }) {
  const locale = useAssistantLocale();
  const [expanded, setExpanded] = useViewState("compaction-summary", false);
  const bodyId = useId();

  return (
    <div className="drawboy-compaction" data-mode={mode}>
      <Group className="drawboy-compaction-rule" gap="sm" wrap="nowrap">
        <div className="drawboy-hairline" />

        <Group className="drawboy-shrink0" gap={6} wrap="nowrap">
          <IconCompress className="drawboy-tone-muted" size={13} />

          <Text c="dimmed" size="xs">
            {locale.compactionSeams[mode]}
          </Text>
        </Group>

        <div className="drawboy-hairline" />
      </Group>

      {memo === undefined || memo.trim() === ""
        ? null
        : (
            <>
              <UnstyledButton
                aria-controls={bodyId}
                aria-expanded={expanded}
                className="drawboy-compaction-toggle"
                onClick={() => setExpanded(!expanded)}
              >
                {expanded ? locale.hideSummary : locale.showSummary}
              </UnstyledButton>

              <Collapse expanded={expanded} id={bodyId} keepMounted={false}>
                <Text c="dimmed" className="drawboy-compaction-summary" size="xs">
                  {memo}
                </Text>
              </Collapse>
            </>
          )}
    </div>
  );
}
