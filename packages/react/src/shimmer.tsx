// The waiting shimmer: presence without noise while the first token is on its way.

import { Group, Text } from "@mantine/core";

import { useAssistantLocale } from "./context";
import { IconSparkles } from "./icons";

export function Shimmer() {
  const locale = useAssistantLocale();

  return (
    <Group gap={8} wrap="nowrap">
      <IconSparkles className="drawboy-waiting-icon" size={16} />

      <Text className="drawboy-waiting-label" size="sm">
        {locale.waitingLabel}
      </Text>
    </Group>
  );
}
