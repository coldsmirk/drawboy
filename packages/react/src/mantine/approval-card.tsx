// The approval a call waits behind: the act, what it would run with, and two buttons.

import type { ToolCardProps } from "../faces";

import { Button, Group, Stack } from "@mantine/core";
import { useState } from "react";

import { useAssistantLocale, useAssistantUi } from "../context";
import { faceMember } from "../faces";
import { ToolIcon, ToolSubject, useToolLabel } from "../tool-words";
import { CardHead } from "./card-head";
import { useToolDetail } from "./tool-detail";

/**
 * The card of a call that asks to be approved.
 */
export function ApprovalCard({ call, waiting }: ToolCardProps) {
  const ui = useAssistantUi();
  const locale = useAssistantLocale();
  const { label, named } = useToolLabel(call);
  const detail = useToolDetail(call);
  // Which verdict is on its way (its button shows the wait).
  const [verdict, setVerdict] = useState<boolean | null>(null);
  const { answering } = waiting;

  function decide(approved: boolean) {
    setVerdict(approved);
    void waiting.answer({ approved });
  }

  return (
    <Stack className="drawboy-card drawboy-raised" gap="sm">
      <CardHead call={call} state={locale.interactionWaiting.approval}>
        <span className="drawboy-call-label">{label}</span>

        {/* Named here only by the host: the arguments beneath say what the kit would guess. */}
        {faceMember(call.name, "subject", ui) === undefined
          ? null
          : <span className="drawboy-call-subject"><ToolSubject call={call} /></span>}
      </CardHead>

      {detail === null ? null : <div className="drawboy-card-detail">{detail}</div>}

      <Group gap="xs" justify="flex-end">
        <Button
          disabled={answering && verdict !== false}
          loading={answering && verdict === false}
          size="xs"
          variant="default"
          onClick={() => decide(false)}
        >
          {locale.deny}
        </Button>

        <Button
          disabled={answering && verdict !== true}
          leftSection={<ToolIcon call={call} />}
          loading={answering && verdict === true}
          size="xs"
          onClick={() => decide(true)}
        >
          {/* A host names the act as its own buttons do; the kit's words for a tool nobody named
              would press as a wire name. */}
          {named ? label : locale.approve}
        </Button>
      </Group>
    </Stack>
  );
}
