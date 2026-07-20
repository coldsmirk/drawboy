// The shipped `sources` data-frame convention: a compact list of {title, url} references
// (PROTOCOL.md §3.5). Hosts with richer payloads register their own dataRenderers entry.

import { Anchor, Group, Stack, Text } from "@mantine/core";

import { useAssistantLocale } from "./context";
import { IconWorld } from "./icons";

interface SourceEntry {
  title?: string;
  url?: string;
}

export function Sources({ payload }: { payload: unknown }) {
  const locale = useAssistantLocale();
  const entries = Array.isArray(payload)
    ? (payload as SourceEntry[]).filter(entry => typeof entry?.url === "string")
    : [];

  if (entries.length === 0) {
    return null;
  }

  return (
    <Stack className="drawboy-sources" gap={4}>
      <Group gap={6}>
        <IconWorld className="drawboy-tone-muted" size={13} />

        <Text c="dimmed" size="xs">
          {locale.sourcesLabel}
        </Text>
      </Group>

      {entries.map((entry, index) => (
        <Anchor key={index} href={entry.url} rel="noreferrer" size="xs" target="_blank">
          {entry.title ?? entry.url}
        </Anchor>
      ))}
    </Stack>
  );
}
