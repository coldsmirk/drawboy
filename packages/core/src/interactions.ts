// What a card and an answer to it say of one another.

import type { Answer, InteractionAnswer, ToolPart } from "./protocol";

function sameEntry(one: Answer, other: Answer): boolean {
  return one.question_id === other.question_id
    && one.text === other.text
    && one.selected.length === other.selected.length
    && one.selected.every((id, index) => other.selected[index] === id);
}

/**
 * Whether two answers say the same.
 */
export function sameAnswer(one: InteractionAnswer, other: InteractionAnswer): boolean {
  if ("answers" in one || "answers" in other) {
    return "answers" in one
      && "answers" in other
      && one.answers.length === other.answers.length
      && one.answers.every((entry, index) => sameEntry(entry, other.answers[index]!));
  }

  return one.approved
    ? other.approved
    : !other.approved && one.reason === other.reason;
}

/**
 * The answer the card `id` of `call` took; `undefined` where it took none.
 */
export function answerOf(call: ToolPart, id: string): InteractionAnswer | undefined {
  return call.interactions?.find(card => card.id === id)?.answer;
}

/**
 * An answer's size as the server measures it: its JSON, in UTF-8 bytes.
 */
export function answerBytes(answer: InteractionAnswer): number {
  return new TextEncoder().encode(JSON.stringify(answer)).length;
}
