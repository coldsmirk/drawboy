// A renderer of the host's for the `metrics` data its tools emit (`dataRenderers`), which stands
// beside the kit's own `sources`.

import type { DataRenderer } from "@coldsmirk/drawboy-react";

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
          {`“${payload.query}”: ${payload.results} results in ${payload.latency_ms} ms`}
        </Text>
      </Group>
    </Paper>
  );
};
