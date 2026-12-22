// What the user answered, read back from a call's cards.

import type { InteractionAnswer, ToolPart } from "@coldsmirk/drawboy-core";

/**
 * An answer's size as the server measures it: its JSON, in UTF-8 bytes.
 */
export function answerBytes(answer: InteractionAnswer): number {
  return new TextEncoder().encode(JSON.stringify(answer)).length;
}

/**
 * Why the user declined the call, in their own words; `null` where they did not, or gave no reason.
 */
export function denialReason({ interactions = [] }: ToolPart): string | null {
  for (const interaction of interactions) {
    if (interaction.kind === "approval" && interaction.answer?.approved === false) {
      return interaction.answer.reason ?? null;
    }
  }

  return null;
}

/**
 * A question the user answered: the options they chose, as they were labelled, and what they typed.
 */
export interface AnsweredQuestion {
  question: string;
  answers: string[];
}

/**
 * The questions the call asked and the user answered, in the order they were asked.
 */
export function answeredQuestions({ interactions = [] }: ToolPart): AnsweredQuestion[] {
  return interactions.flatMap(interaction => {
    if (interaction.kind !== "question" || interaction.answer === undefined) {
      return [];
    }

    const { questions, answer } = interaction;

    return answer.answers.flatMap(given => {
      const asked = questions.find(question => question.id === given.question_id);

      if (asked === undefined) {
        return [];
      }

      const chosen = asked.options.filter(option => given.selected.includes(option.id)).map(option => option.label);

      return [{ question: asked.question, answers: given.text === undefined ? chosen : [...chosen, given.text] }];
    });
  });
}
