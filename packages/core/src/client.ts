// The assistant client as a host sees it.
//
// `client/` holds what it is made of; `client/create-assistant-client.ts` puts that together.

import type {
  AssistantStatus,
  ChatAttachment,
  ContextUsage,
  DataPart,
  Frame,
  Interaction,
  InteractionAnswer,
  ModelChoice,
  PendingInteraction,
  Retry,
  SessionDetail,
  SessionList,
  ToolPart,
  UiMessage
} from "./protocol";
import type { Transport, TransportError } from "./transport";

/**
 * What the host wires the client to. Only `transport` is required. Every callback is isolated:
 * one that throws is reported (`reportError`) and the client carries on.
 */
export interface AssistantClientAdapters {
  /**
   * One request against the chat mount (`/chat`, `/sessions/{id}`, …): the adapter prepends
   * its base URL and carries the host's authentication.
   */
  transport: Transport;
  /**
   * A stored conversation changed: a turn of it ended, its context was folded, or it was deleted.
   * A host that keeps conversations, or a list of them, reads them again here.
   */
  onSessionChanged?: (id: string) => void;
  /**
   * Every error the state's `error` takes, which holds it by then. A host that tells of errors its own
   * way may take one over here, `client.clearError()`, and leave the rest to what draws
   * `state.error`.
   */
  onError?: (error: AssistantError) => void;
  /**
   * Every `401` any request meets: the host's authentication expired. The client raises no
   * error of its own for it.
   */
  onUnauthorized?: (error: TransportError) => void;
  /**
   * Every tool call that ends, once — the host's cache-invalidation seam (the input names what the
   * call touched). Told as the turn's stream says it, or, for a call that ended without the view
   * hearing it, as the server's record takes the view's place: after a broken stream, or of a turn
   * the view watches. A conversation opened with its calls ended tells none of them.
   */
  onToolResult?: (call: ToolPart) => void;
  /**
   * Every `data` part a tool emits, besides its place in the transcript: the state holds it by then.
   */
  onData?: (part: DataPart) => void;
}

/**
 * What a request of the client's met, by code; the UI says it in its own words.
 */
export type AssistantErrorCode
  = | "send_rejected"
    | "send_never_landed"
    | "session_load_failed"
    | "interaction_failed"
    | "interaction_stale"
    | "cancel_failed"
    | "compact_failed"
    | "delete_failed"
    | "model_unavailable"
    | "protocol_mismatch";

/**
 * An error for the user. `cause` is what failed (a {@link TransportError} carries the refusal's
 * code and message).
 */
export interface AssistantError {
  code: AssistantErrorCode;
  cause?: unknown;
}

/**
 * What the user is writing.
 */
export interface Draft {
  text: string;
  attachments: ChatAttachment[];
}

/**
 * A message waiting for the running turn to end.
 */
export interface QueuedMessage {
  id: string;
  text: string;
  options: SendOptions;
}

/**
 * The view's turn: none; a send in flight; a turn streaming into the view; or a turn the server
 * runs that the view watches without a stream.
 */
export type TurnStatus = "idle" | "sending" | "streaming" | "observing";

/**
 * The client's whole observable state — one immutable snapshot per change.
 */
export interface AssistantClientState {
  sessionId: string | null;
  messages: UiMessage[];
  status: TurnStatus;
  usage: ContextUsage | null;
  /**
   * The running turn is folding its context.
   */
  compacting: boolean;
  /**
   * The session whose manual compaction is in flight (it holds that session's lease).
   */
  compactingSession: string | null;
  /**
   * A stored session is loading into the view (sends wait: the view still shows the previous
   * one).
   */
  loadingSession: boolean;
  /**
   * The card that waits for the user.
   */
  pendingInteraction: PendingInteraction | null;
  /**
   * An answer to the pending card is on its way: the card stays (inert) until the stream says it
   * is resolved, and is answerable again if the answer did not land.
   */
  answering: boolean;
  /**
   * The provider hiccup the running turn is waiting out.
   */
  retry: Retry | null;
  /**
   * A cancel was requested for the running turn.
   */
  cancelling: boolean;
  /**
   * Messages sent while a turn ran, in order; each goes out when the turn before it ends.
   */
  queue: QueuedMessage[];
  /**
   * What the user is writing. It is the client's, not a conversation's: it stays through
   * {@link AssistantClient.newSession} and {@link AssistantClient.openSession}, and what never
   * landed goes back into it, ahead of what is typed.
   */
  draft: Draft;
  /**
   * The latest error, until it is cleared, a message is sent, or the view changes.
   */
  error: AssistantError | null;
  /**
   * The server's latest status report ({@link AssistantClient.refreshStatus}).
   */
  assistant: AssistantStatus | null;
  /**
   * The model the user picked ({@link AssistantClient.selectModel}), as a {@link ModelChoice}
   * id; `null` follows the deployment's default. What the view's next turn runs on is
   * {@link currentModel}.
   */
  model: string | null;
}

/**
 * Where a message's words are. `"sent"`: in the conversation. `"queued"`: in the queue, until the
 * running turn ends. `"failed"`: back in the draft, never having landed. `"refused"`: still the
 * caller's — there was nothing to say; the view cannot send now, or the assistant is off
 * ({@link canSend}); something the server would refuse is in the way ({@link messageObstacle},
 * {@link draftObstacle}); or the server's status had to be read first, and could not be
 * (`state.error` says so) or found the view at something else.
 */
export type SendOutcome = "sent" | "queued" | "failed" | "refused";

/**
 * What became of an answer. `"landed"`: its card took it. `"stale"`: its card no longer waited, and
 * did not take it. `"failed"`: it reached no card, which waits still.
 */
export type AnswerOutcome = "landed" | "stale" | "failed";

/**
 * What a turn, or a fold the user asks for, runs with.
 */
export interface TurnOptions {
  /**
   * The opaque host context for this turn.
   */
  context?: unknown;
  /**
   * The model to run on (a {@link ModelChoice} id); absent: {@link currentModel} as the act is
   * made — a queued message keeps the model it was sent to.
   */
  model?: string;
}

export interface SendOptions extends TurnOptions {
  attachments?: ChatAttachment[];
}

/**
 * One entry of the frame log ({@link AssistantClient.subscribeFrames}): a frame of a turn the
 * client streams, as it is applied, or the end of that stream — `finished` when the server's
 * `finish` arrived, not when the stream broke off. `at` is the wall clock (ms).
 */
export type FrameLogEntry
  = | { kind: "frame"; frame: Frame; at: number }
    | { kind: "end"; finished: boolean; at: number };

export interface AssistantClientOptions {
  /**
   * The pause before a broken or watched turn is read back (the server needs a moment to notice a
   * broken stream and commit the turn); it doubles from read to read, up to eight seconds.
   */
  reconcilePauseMs?: number;
  /**
   * How long a stop the server cannot place yet — the send it stops has not reached it — waits for
   * the turn to start before the request is dropped after all (three seconds by default).
   */
  cancelGraceMs?: number;
}

export interface AssistantClient {
  getState: () => AssistantClientState;
  subscribe: (listener: () => void) => () => void;
  /**
   * Send a message, or queue it behind the running turn. Never answers a card, and neither reads
   * nor clears the draft. Resolves as the message has landed or has not: its turn's end is
   * `state.status`. Held to {@link messageObstacle}, by the status as it has been read.
   */
  send: (text: string, options?: SendOptions) => Promise<SendOutcome>;
  /**
   * What Enter does: send the draft or, while an approval waits and the draft is words alone,
   * decline the approval with them for its reason ({@link waitingApproval}) — `"answered"`, the
   * running turn reading them. A draft something is in the way of ({@link draftObstacle}) is
   * `"refused"`, and stays as it is. The server's status is read first where it has not been, and
   * what is submitted is settled before that: where the view was left meanwhile, or the draft would
   * now be another, or go to another card or to none, it is `"refused"` too.
   */
  submitDraft: (options?: TurnOptions) => Promise<SendOutcome | "answered">;
  /**
   * Ask the conversation's latest question again, its images with it, as a message of its own
   * under the record of the first: what a turn that failed offers. `"refused"` where there is none
   * to ask now ({@link repeatableQuestion}). The server's status is read first where it has not been,
   * and the question is the one asked before that: `"refused"` where its view was left meanwhile, or
   * its conversation went on.
   */
  askAgain: (options?: TurnOptions) => Promise<Exclude<SendOutcome, "queued">>;
  /**
   * Change the draft: to `change`, or to what it makes of the present one.
   */
  setDraft: (change: Draft | ((present: Draft) => Draft)) => void;
  /**
   * Remove a queued message.
   */
  dequeue: (id: string) => void;
  /**
   * Stop the running turn, wherever it runs (the server records it as cancelled). The queued
   * messages go back into the draft at once.
   */
  cancel: () => Promise<void>;
  /**
   * Pick the model the view's next turns run on (a {@link ModelChoice} id; `null`: the
   * deployment's default). Opening a conversation picks the model it last ran on, while that
   * one is offered.
   */
  selectModel: (id: string | null) => void;
  /**
   * An empty view for a new conversation.
   */
  newSession: () => void;
  /**
   * Show a stored conversation; resolves as it is on view, its turn running or not. The last one
   * asked for is the one that stands: an earlier opening still loading is `"superseded"`. Asking
   * for the one on view calls off another that is loading, and one the view streams stays as it is.
   */
  openSession: (id: string) => Promise<"opened" | "superseded" | "not_found" | "failed">;
  /**
   * Answer the card `id` names, and no other: one that no longer waits is sent nothing, and the
   * answer is `"stale"`.
   */
  answerInteraction: (id: string, answer: InteractionAnswer) => Promise<AnswerOutcome>;
  /**
   * Fold the open conversation's context now. `"unchanged"`: there was nothing to fold. `"busy"`: a
   * turn, a load or another fold is in its way.
   */
  compactSession: (options?: TurnOptions) => Promise<"compacted" | "unchanged" | "busy" | "failed">;
  /**
   * Delete a stored conversation. `"busy"`: a turn of it runs. One already gone is `"deleted"`.
   */
  deleteSession: (id: string) => Promise<"deleted" | "busy" | "failed">;
  /**
   * Read the server's status into the state; `null` when it could not be read.
   */
  refreshStatus: () => Promise<AssistantStatus | null>;
  /**
   * One page of the user's conversations, most recently active first. Rejects on failure.
   */
  fetchSessions: (cursor?: string, limit?: number) => Promise<SessionList>;
  clearError: () => void;
  /**
   * Every frame of every turn the view streams, as it is applied, and the end of each stream —
   * the devtools' frame log. Returns the unsubscribe.
   */
  subscribeFrames: (listener: (entry: FrameLogEntry) => void) => () => void;
  /**
   * The server's record of a session. Rejects on failure.
   */
  readSession: (id: string) => Promise<SessionDetail>;
}

/**
 * The model the view's next turn runs on: the user's pick while the server offers it, else the
 * deployment's default — `null` before the status is read, or while the assistant is off.
 */
export function currentModel(state: AssistantClientState): ModelChoice | null {
  const models = state.assistant?.models ?? [];

  return models.find(choice => choice.id === state.model)
    ?? models.find(choice => choice.id === state.assistant?.default_model)
    ?? null;
}

/**
 * The approval that waits, which a draft of words alone declines ({@link
 * AssistantClient.submitDraft}); `null` where none does, or its answer is on its way.
 */
export function waitingApproval(state: AssistantClientState): Extract<Interaction, { kind: "approval" }> | null {
  const interaction = state.pendingInteraction?.interaction;

  return interaction?.kind === "approval" && !state.answering ? interaction : null;
}
