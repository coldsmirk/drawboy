// The compaction seam: a quiet centered divider. The summary (when the server derived one, i.e.
// after a reload) sits behind a spoiler; a seam inserted live has no text yet.

import { Group, Spoiler, Text } from "@mantine/core";

import { useAssistantLocale } from "./context";
import { IconCompress } from "./icons";

export function CompactionMarker({ text }: { text: string }) {
  const locale = useAssistantLocale();

  return (
    <div className="drawboy-compaction">
      <Group className="drawboy-compaction-rule" gap="sm" wrap="nowrap">
        <div className="drawboy-hairline" />

        <Group className="drawboy-shrink0" gap={6} wrap="nowrap">
          <IconCompress className="drawboy-tone-muted" size={13} />

          <Text c="dimmed" size="xs">
            {locale.compactionSeam}
          </Text>
        </Group>

        <div className="drawboy-hairline" />
      </Group>

      {text.trim() === ""
        ? null
        : (
            <Spoiler
              hideLabel={locale.hideSummary}
              maxHeight={0}
              showLabel={locale.showSummary}
              styles={{ control: { fontSize: "var(--mantine-font-size-xs)" } }}
            >
              <Text c="dimmed" className="drawboy-compaction-summary" mt={4} size="xs">
                {text}
              </Text>
            </Spoiler>
          )}
    </div>
  );
}
