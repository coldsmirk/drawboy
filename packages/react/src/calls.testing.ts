// Calls as the specs write them: by how they stand, everything else filled in. Not exported.

import type { Interaction, Question, QuestionAnswer, ToolPart } from "@coldsmirk/drawboy-core";

type Standing<T> = T extends ToolPart ? Omit<T, "input" | "interactions" | "name" | "tool_call_id" | "type"> : never;

/**
 * How a call stands: its state, with what that state carries.
 */
export type CallStanding = Standing<ToolPart>;

export const DONE: CallStanding = { state: "output_available", output: {} };

export function toolCall(
  id: string,
  name: string,
  standing: CallStanding = DONE,
  more: Partial<Pick<ToolPart, "input" | "interactions">> = {}
): ToolPart {
  return {
    type: "tool",
    tool_call_id: id,
    name,
    input: {},
    ...standing,
    ...more
  };
}

/**
 * The card of an approval of `input`; declined for `reason`, approved, or waiting.
 */
export function approvalOf(input: unknown, answered?: { approved: true } | { approved: false; reason?: string }): Interaction {
  const card: Interaction = {
    id: "i1",
    kind: "approval",
    input
  };

  return answered === undefined ? card : { ...card, answer: answered };
}

export const OVERWRITE: Question = {
  id: "q1",
  question: "覆盖还是新建？",
  multi_select: false,
  options: [
    { id: "overwrite", label: "覆盖" },
    {
      id: "create",
      label: "新建",
      description: "保留原件"
    }
  ]
};

export function questionsOf(questions: Question[], answer?: QuestionAnswer): Interaction {
  const card: Interaction = {
    id: "i2",
    kind: "question",
    questions
  };

  return answer === undefined ? card : { ...card, answer };
}
