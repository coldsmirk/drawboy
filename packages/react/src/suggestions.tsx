// Starter prompts for an empty conversation; picking one sends it.

import { Stack, Text, UnstyledButton } from "@mantine/core";

import { useAssistant } from "./context";

export function Suggestions({ prompts, getContext }: { prompts: string[]; getContext?: () => unknown }) {
  const client = useAssistant();

  if (prompts.length === 0) {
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
