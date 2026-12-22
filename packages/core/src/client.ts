// The assistant client as a host sees it.
//
// `client/` holds what it is made of; `client/create-assistant-client.ts` puts that together.

import type {
  AssistantStatus,
  ChatAttachment,
  ContextUsage,
  FailureClass,
  Frame,
  InteractionAnswer,
  ModelChoice,
  PendingInteraction,
  SessionDetail,
  SessionList,
  ToolState,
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
   * A session-detail cache (a TanStack Query host wires its query client here). Opening a
   * session reads through it; reads that must see the server's word — reconciling a broken
   * turn, watching a running one — bypass it. The client invalidates a session whenever its
   * turn, compaction, or deletion changes it.
   */
  sessionCache?: {
    fetchSession: (id: string) => Promise<SessionDetail>;
    invalidateSession: (id: string) => void;
    invalidateSessions: () => void;
  };
  /**
   * Every user-facing notice, besides the state's `notice` (a host toasting its own way sets
   * the panel's default rendering aside).
   */
  notify?: (notice: AssistantNotice) => void;
  /**
   * Every `401` any request meets: the host's authentication expired. The client raises no
   * notice of its own for it.
   */
  onUnauthorized?: (error: TransportError) => void;
  /**
   * Every tool call that ends, once — the host's cache-invalidation seam (the input names what the
   * call touched). Told as the turn's stream says it, or, for a call that ended without the view
   * hearing it, as the server's record takes the view's place: after a broken stream, or of a turn
   * the view watches. A conversation opened with its calls ended tells none of them.
   */
  onToolResult?: (result: ToolResult) => void;
  /**
   * Every `data` part a tool emits, besides its place in the transcript.
   */
  onData?: (data: { toolCallId: string; dataType: string; payload: unknown }) => void;
}

/**
 * One settled tool call, as `onToolResult` reports it.
 */
export interface ToolResult {
  toolCallId: string;
  name: string;
  input: unknown;
  state: ToolState;
  summary: string;
}

/**
 * Why a request of the client's failed, or what it concluded — by code; the UI localizes.
 */
export type AssistantNoticeCode
  = | "send_rejected"
    | "send_never_landed"
    | "session_load_failed"
    | "interaction_failed"
    | "cancel_failed"
    | "compact_failed"
    | "compact_noop"
    | "delete_failed"
    | "model_unavailable"
    | "protocol_mismatch";

/**
 * A user-facing notice. `error` is what failed (a {@link TransportError} carries the server's
 * code and message).
 */
export interface AssistantNotice {
  code: AssistantNoticeCode;
  error?: unknown;
}

/**
 * A provider hiccup the running turn is waiting out.
 */
export interface RetryState {
  attempt: number;
  maxAttempts: number;
  delayMs: number;
  code: FailureClass;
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
  pendingInteraction: PendingInteraction | null;
  /**
   * An answer to the pending card is on its way: the card stays (inert) until the stream says it
   * is resolved, and is answerable again if the answer did not land.
   */
  answering: boolean;
  retry: RetryState | null;
  /**
   * A cancel was requested for the running turn.
   */
  cancelling: boolean;
  /**
   * Messages sent while a turn ran, in order; each goes out when the turn before it ends.
   */
  queue: QueuedMessage[];
  /**
   * Messages for the user's draft, unsent, oldest first — withdrawn by a stop, rolled back after
   * they were sent, queued in a view that was left, or put there by the host
   * ({@link AssistantClient.fillDraft}) — until {@link AssistantClient.takeHandedBack} collects
   * them (the composer puts them in the draft).
   */
  handedBack: QueuedMessage[];
  /**
   * The latest notice, until dismissed or the view changes.
   */
  notice: AssistantNotice | null;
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
 * What a send resolved to. `"answered"`: it answered the waiting approval, as the words of a
 * denial. `"rolled_back"`: the turn provably does not exist server-side and its message left the
 * view, or the words of a denial did not go through; either way they were handed back. `"queued"`:
 * it waits for the running turn.
 * `"refused"`: the client could not send now (an empty message, a loading view, a compaction
 * holding the session).
 */
export type SendResolution = "completed" | "answered" | "rolled_back" | "queued" | "refused";

export interface SendOptions {
  attachments?: ChatAttachment[];
  /**
   * The opaque host context for this turn.
   */
  context?: unknown;
  /**
   * The model to answer with (a {@link ModelChoice} id); absent: {@link currentModel} as the
   * message is sent — a queued message keeps the model it was sent to.
   */
  model?: string;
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
   * The pause before each read-back of a broken or watched turn (the server needs a moment to
   * notice a broken stream and commit the turn); a watch doubles it up to eight seconds.
   */
  reconcilePauseMs?: number;
  /**
   * How long a stop pressed before the server started the turn waits for the `turn_start` that
   * names the turn before the request is dropped after all (three seconds by default).
   */
  cancelGraceMs?: number;
}

export interface AssistantClient {
  getState: () => AssistantClientState;
  subscribe: (listener: () => void) => () => void;
  /**
   * Send a message: run a turn now, or queue it behind the running one. While an approval waits, a
   * message of words alone answers it instead: the call is declined and the running turn reads
   * the words ({@link answersApproval}).
   */
  send: (text: string, options?: SendOptions) => Promise<SendResolution>;
  /**
   * Ask the conversation's latest question again, its images with it, as a message of its own
   * under the record of the first: what a turn that failed offers. `context` is the host context of
   * this turn. Refused while a turn runs.
   */
  askAgain: (context?: unknown) => Promise<SendResolution>;
  /**
   * Put words in the user's draft, unsent. They go ahead of anything typed there; a draft whose
   * composer is not mounted yet takes them once it is.
   */
  fillDraft: (text: string) => void;
  /**
   * Remove a queued message.
   */
  dequeue: (id: string) => void;
  /**
   * Stop the running turn, wherever it runs (the server records it as cancelled). The queued
   * messages are withdrawn at once, into `handedBack`.
   */
  cancel: () => Promise<void>;
  /**
   * Collect the messages handed back to the user, leaving none.
   */
  takeHandedBack: () => QueuedMessage[];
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
   * Load a stored conversation (the one the view already streams stays as it is).
   */
  openSession: (id: string) => Promise<void>;
  /**
   * Answer the waiting card. An answer that does not go through raises a notice.
   */
  answerInteraction: (answer: InteractionAnswer) => Promise<void>;
  /**
   * Fold the open conversation's context now.
   */
  compactSession: () => Promise<void>;
  /**
   * Delete a stored conversation; resolves whether it was deleted (a failure raises a notice).
   */
  deleteSession: (id: string) => Promise<boolean>;
  /**
   * Read the server's status into the state; `null` when it could not be read.
   */
  refreshStatus: () => Promise<AssistantStatus | null>;
  /**
   * One page of the user's conversations, most recently active first. Rejects on failure.
   */
  fetchSessions: (cursor?: string, limit?: number) => Promise<SessionList>;
  dismissNotice: () => void;
  /**
   * Every frame of every turn the view streams, as it is applied, and the end of each stream —
   * the devtools' frame log. Returns the unsubscribe.
   */
  subscribeFrames: (listener: (entry: FrameLogEntry) => void) => () => void;
  /**
   * The server's record of a session, read past the session cache (what a view is checked
   * against). Rejects on failure.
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
 * Whether a message of words alone sent now answers the approval card that waits, rather than
 * waiting for the turn to end.
 */
export function answersApproval(state: AssistantClientState): boolean {
  return state.pendingInteraction?.kind === "approval" && !state.answering;
}
