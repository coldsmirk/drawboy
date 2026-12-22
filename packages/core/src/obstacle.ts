// Why a message, the draft or an answer cannot go: the server's limits (docs/PROTOCOL.md §8) and what
// the model reads, held before anything is sent. A refusal of the server's for one of these is
// written for whoever debugs a client, so nobody who writes a message should meet it.

import type { AssistantClientState, Draft } from "./client";
import type { InteractionAnswer } from "./protocol";

import { attachmentBytes } from "./attachments";
import { currentModel, waitingApproval } from "./client";
import { answerBytes } from "./interactions";
import { sentAs } from "./reducer";

/**
 * Why a message cannot go as it stands.
 */
export type MessageObstacle
  = | { code: "message_too_long"; characters: number; max: number }
    | { code: "images_unsupported" }
    | { code: "too_many_images"; images: number; max: number }
    | { code: "image_too_large"; bytes: number; max: number };

/**
 * Why an answer to a card cannot go as it stands.
 */
export interface AnswerObstacle {
  code: "answer_too_long";
  bytes: number;
  max: number;
}

/**
 * Why `message` cannot go to `model` (a model choice's id; absent: {@link currentModel}), or `null`.
 * Judged by the server's status: while that is unread, nothing is known to be in the way.
 */
export function messageObstacle(state: AssistantClientState, { text, attachments }: Draft, model?: string): MessageObstacle | null {
  const { assistant } = state;

  if (assistant === null) {
    return null;
  }

  const { limits, models } = assistant;
  const { length: characters } = [...text.trim()];

  if (characters > limits.max_message_chars) {
    return {
      code: "message_too_long",
      characters,
      max: limits.max_message_chars
    };
  }

  const reader = model === undefined ? currentModel(state) : models.find(choice => choice.id === model);

  if (attachments.length > 0 && reader?.vision === false) {
    return { code: "images_unsupported" };
  }

  if (attachments.length > limits.max_attachments) {
    return {
      code: "too_many_images",
      images: attachments.length,
      max: limits.max_attachments
    };
  }

  const bytes = Math.max(0, ...attachments.map(attachment => attachmentBytes(attachment)));

  return bytes > limits.max_attachment_bytes
    ? {
        code: "image_too_large",
        bytes,
        max: limits.max_attachment_bytes
      }
    : null;
}

/**
 * Why `answer` cannot go to its card, or `null`: as {@link messageObstacle} judges a message.
 */
export function answerObstacle({ assistant }: AssistantClientState, answer: InteractionAnswer): AnswerObstacle | null {
  if (assistant === null) {
    return null;
  }

  const { max_answer_bytes: max } = assistant.limits;
  const bytes = answerBytes(answer);

  return bytes > max
    ? {
        code: "answer_too_long",
        bytes,
        max
      }
    : null;
}

/**
 * The draft as the answer to a card.
 */
export interface DraftAnswer {
  id: string;
  answer: { approved: false; reason: string };
}

/**
 * The answer the draft is while an approval waits and the draft is words alone: a denial, with them
 * for its reason. `null` where the draft is a message.
 */
export function draftAnswer(state: AssistantClientState): DraftAnswer | null {
  const { text, attachments } = state.draft;
  const reason = text.trim();
  const approval = attachments.length === 0 && reason !== "" ? waitingApproval(state) : null;

  return approval && { id: approval.id, answer: { approved: false, reason } };
}

/**
 * Why the draft cannot go as it stands, as the message or the answer that `submitDraft` would send;
 * `null` where nothing is in its way. An empty draft has nothing in its way, and nothing to send.
 */
export function draftObstacle(state: AssistantClientState, model?: string): AnswerObstacle | MessageObstacle | null {
  const denial = draftAnswer(state);

  return denial === null ? messageObstacle(state, state.draft, model) : answerObstacle(state, denial.answer);
}

/**
 * Whether the view can send at all: the assistant is on, by the status as it has been read; no
 * conversation is loading into the view; and no fold the user asked for holds the one it shows.
 */
export function canSend({
  assistant,
  loadingSession,
  compactingSession,
  sessionId
}: AssistantClientState): boolean {
  return assistant?.enabled !== false
    && !loadingSession
    && (compactingSession === null || compactingSession !== sessionId);
}

/**
 * The conversation's latest question as `askAgain` would send it to `model`, its images with it;
 * `null` where it would refuse to.
 */
export function repeatableQuestion(state: AssistantClientState, model?: string): Draft | null {
  if (state.status !== "idle" || !canSend(state)) {
    return null;
  }

  const question = state.messages.findLast(message => message.role === "user");
  const sent = question === undefined ? null : sentAs(question);

  return sent !== null && messageObstacle(state, sent, model) === null ? sent : null;
}
