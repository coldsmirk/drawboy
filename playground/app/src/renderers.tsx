// The playground's custom-renderer examples. Each proves one override point on
// <AssistantProvider>: a per-`data_type` card (`dataRenderers`) for the host's `metrics` data
// parts, and a per-tool face (`tools.note_stats.render`) replacing the default ToolCard.

import type { DataRenderer, ToolRenderer } from "@coldsmirk/drawboy-react";

import { Badge, Group, Paper, Text } from "@mantine/core";

interface Metrics {
  latency_ms: number;
  results: number;
  query: string;
}

function isMetrics(payload: unknown): payload is Metrics {
  return (
    typeof payload === "object"
    && payload !== null
    && "latency_ms" in payload
    && typeof payload.latency_ms === "number"
    && "results" in payload
    && typeof payload.results === "number"
    && "query" in payload
    && typeof payload.query === "string"
  );
}

/**
 * `dataRenderers.metrics` — the host's custom `metrics` data parts as a stat strip. The
 * built-in `sources` convention renders through the shipped renderer right next to this card,
 * so the `data` scenario shows both paths at once.
 */
export const metricsRenderer: DataRenderer = ({ payload }) => {
  if (!isMetrics(payload)) {
    return null;
  }

  return (
    <Paper withBorder className="playground-metrics" p="xs" radius="md">
      <Group gap="xs" wrap="nowrap">
        <Badge size="sm" variant="light">
          metrics
        </Badge>

        <Text c="dimmed" size="sm">
          「
          {payload.query}
          」 ·
          {" "}
          {payload.results}
          {" "}
          results ·
          {" "}
          {payload.latency_ms}
          ms
        </Text>
      </Group>
    </Paper>
  );
};

/**
 * `tools.note_stats.render` — a deliberately different face for one tool name (a flat chip row
 * instead of the expandable ToolCard), so the override point is visually unmistakable in the
 * multi-step scenario.
 */
export const noteStatsRenderer: ToolRenderer = part => (
  <Group className="playground-note-stats" gap="xs" wrap="nowrap">
    <Badge color={part.state === "output_available" ? "teal" : "gray"} size="sm" variant="light">
      note_stats
    </Badge>

    <Text c="dimmed" size="sm">
      {part.summary ?? part.state}
    </Text>
  </Group>
);
