// Under a settled reply: the kit's copy action, and what the model offers to be asked next. That comes in
// a fence it writes for the host, which hides it from the reply and draws its lines as buttons.

import type { UiMessage } from "@coldsmirk/drawboy-core";

import { useSend } from "@coldsmirk/drawboy-react";
import { messageFences } from "@coldsmirk/drawboy-react/fences";
import { Actions } from "@coldsmirk/drawboy-react/mantine";
import { Button, Stack } from "@mantine/core";

/**
 * The language of the fence the questions come in.
 */
export const NEXT_QUESTIONS = "next_questions";

export function ReplyFoot({ message }: { message: UiMessage }) {
  const send = useSend();
  const lines = messageFences(message)
    .filter(({ language, closed }) => closed && language === NEXT_QUESTIONS)
    .flatMap(({ code }) => code.split("\n"));
  const questions = [...new Set(lines)].filter(line => line.trim() !== "");

  return (
    <Stack align="flex-start" gap="xs">
      <Actions message={message} />

      {questions.map(question => (
        <Button key={question} size="compact-sm" variant="default" onClick={() => void send(question)}>
          {question}
        </Button>
      ))}
    </Stack>
  );
}
