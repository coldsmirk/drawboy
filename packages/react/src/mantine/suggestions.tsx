// Starter prompts for an empty conversation; picking one sends it. None while the assistant is
// off.

import { Stack, Text, UnstyledButton } from "@mantine/core";

import { useAssistantSelector, useSend } from "../context";

export function Suggestions({ prompts }: { prompts: string[] }) {
  const send = useSend();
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
          className="drawboy-suggestion drawboy-edged"
          onClick={() => {
            void send(prompt);
          }}
        >
          <Text size="sm">{prompt}</Text>
        </UnstyledButton>
      ))}
    </Stack>
  );
}
