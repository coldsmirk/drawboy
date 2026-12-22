// The shipped `sources` data convention: a compact list of {title, url} references a tool
// emitted (PROTOCOL.md §6). Only http(s) links render — the payload is tool output, not markup —
// and they open outside the panel. Hosts with richer payloads register their own dataRenderers
// entry.

import { Anchor, Group, Stack, Text } from "@mantine/core";

import { useAssistantLocale } from "../context";
import { IconWorld } from "../icons";

interface SourceEntry {
  title?: unknown;
  url?: unknown;
}

function webUrl(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }

  try {
    const { protocol } = new URL(value);

    return protocol === "https:" || protocol === "http:" ? value : null;
  } catch {
    return null;
  }
}

export function Sources({ payload }: { payload: unknown }) {
  const locale = useAssistantLocale();
  const entries = Array.isArray(payload)
    ? (payload as Array<SourceEntry | null>).flatMap(entry => {
        const url = webUrl(entry?.url);

        return url === null ? [] : [{ url, title: typeof entry?.title === "string" && entry.title !== "" ? entry.title : url }];
      })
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
        <Anchor key={index} href={entry.url} rel="noopener noreferrer" size="xs" target="_blank">
          {entry.title}
        </Anchor>
      ))}
    </Stack>
  );
}
