// The compaction seam: a quiet centered divider where earlier context was folded — into a
// summary (its memo behind a spoiler) or by truncation (nothing to show).

import type { CompactionMode } from "@coldsmirk/drawboy-core";

import { Group, Spoiler, Text } from "@mantine/core";

import { useAssistantLocale } from "../context";
import { IconCompress } from "../icons";
import { useViewState } from "../view-state";

export function CompactionMarker({ mode, memo }: { mode: CompactionMode; memo?: string }) {
  const locale = useAssistantLocale();
  const [expanded, setExpanded] = useViewState("compaction-summary", false);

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
            <Spoiler
              expanded={expanded}
              hideLabel={locale.hideSummary}
              maxHeight={0}
              showLabel={locale.showSummary}
              styles={{ control: { fontSize: "var(--mantine-font-size-xs)" } }}
              onExpandedChange={setExpanded}
            >
              <Text c="dimmed" className="drawboy-compaction-summary" mt={4} size="xs">
                {memo}
              </Text>
            </Spoiler>
          )}
    </div>
  );
}
