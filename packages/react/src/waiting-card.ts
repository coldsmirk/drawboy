// The card a call waits behind, bound to that card: an answer given through it reaches it, or none.

import type { ToolPart } from "@coldsmirk/drawboy-core";

import type { WaitingCard } from "./faces";

import { useMemo } from "react";

import { useAssistant, useAssistantSelector } from "./context";

/**
 * The card `call` waits behind; `undefined` while it waits on nobody.
 */
export function useWaitingCard(call: ToolPart): WaitingCard | undefined {
  const client = useAssistant();
  const interaction = useAssistantSelector(({ pendingInteraction }) => pendingInteraction?.tool_call_id === call.tool_call_id
    ? pendingInteraction.interaction
    : undefined);
  const answering = useAssistantSelector(state => interaction !== undefined && state.answering);

  return useMemo(() => interaction && {
    interaction,
    answering,
    answer: answer => client.answerInteraction(interaction.id, answer)
  }, [client, interaction, answering]);
}
