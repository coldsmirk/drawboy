// Starter prompts for an empty conversation; picking one sends it. None while the assistant is
// off.

import { Stack, Text, UnstyledButton } from "@mantine/core";

import { useAssistant, useAssistantSelector } from "./context";

export function Suggestions({ prompts, getContext }: { prompts: string[]; getContext?: () => unknown }) {
  const client = useAssistant();
  // While the assistant is off a starter prompt would only be refused.
  const off = useAssistantSelector(state => state.assistant?.enabled === false);

  if (prompts.length === 0 || off) {
    return null;
  }

  return (
    <Stack className="drawboy-suggestions" gap="xs">
      {prompts.map(prompt => (
        <UnstyledButton
          key={prompt}
          className="drawboy-suggestion"
          onClick={() => {
            void client.send(prompt, { context: getContext?.() });
          }}
        >
          <Text size="sm">{prompt}</Text>
        </UnstyledButton>
      ))}
    </Stack>
  );
}
