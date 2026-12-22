// The assistant client: a framework-free subscription store (bind it to React with
// useSyncExternalStore, or to anything else) around the chat side of the protocol.
//
// A view's turn runs through explicit states — idle → sending (the request is in flight) →
// streaming (the server started the turn) → idle — and ends in exactly one of three ways: the
// server's `finish` frame (the frames already carried everything to show), a refusal before the
// turn existed (the optimistic message rolls back), or a broken stream. A broken stream never
// guesses: the client reads the session back from the server — bypassing any cache — and shows
// what the server recorded, attributing the send by the ids it minted (never by text). A turn
// the server still runs without this view's stream (the stream broke, or the session was opened
// mid-turn) is `observing`: the client polls until it ends, then shows its record.

import type {
  AnswerResponse,
  AssistantStatus,
  CancelRequest,
  CancelResponse,
  ChatAttachment,
  ChatRequest,
  CompactRequest,
  CompactResponse,
  ContextUsage,
  FailureClass,
  Frame,
  InteractionAnswer,
  MessageRecord,
  ModelChoice,
  PendingInteraction,
  SessionContext,
  SessionDetail,
  SessionList,
  ToolState,
  UiMessage
} from "./protocol";
import type { ToolPart, TurnReduction } from "./reducer";
import type { Transport, TransportInit } from "./transport";

import { nanoid } from "nanoid";

import { deliverAnswer, holdsAnswer } from "./answer-delivery";
import { parseFrame, PROTOCOL_HEADER, PROTOCOL_VERSION } from "./protocol";
import {
  appendNotice,
  applyFrame,
  endedCalls,
  sentAs,
  settleInterrupted,
  startTurn,
  userMessage
} from "./reducer";
import { SseDataParser } from "./sse";
import { request, TransportError } from "./transport";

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

const INITIAL_STATE: AssistantClientState = {
  sessionId: null,
  messages: [],
  status: "idle",
  usage: null,
  compacting: false,
  compactingSession: null,
  loadingSession: false,
  pendingInteraction: null,
  answering: false,
  retry: null,
  cancelling: false,
  queue: [],
  handedBack: [],
  notice: null,
  assistant: null,
  model: null
};

/**
 * Read-backs of a broken turn before its outcome is declared unknown.
 */
const RECONCILE_ATTEMPTS = 3;

/**
 * How many times an answer is sent whose request breaks off without a word of the server's.
 */
const ANSWER_ATTEMPTS = 3;

/**
 * The longest pause between a watch's reads.
 */
const MAX_WATCH_PAUSE_MS = 8000;

/**
 * How long a stop pressed before the server started the turn waits for its `turn_start` (the
 * cancel travels once the turn is named) before the request is dropped after all.
 */
const CANCEL_GRACE_MS = 3000;

/**
 * The running turn's handle.
 */
interface RunningTurn {
  controller: AbortController;
  sessionId: string;
  /**
   * The send's id: the turn's name in a cancel.
   */
  messageId: string;
  /**
   * The server started the turn (`turn_start` arrived).
   */
  started: boolean;
  /**
   * The user stopped the send before the server started it: the cancel waits for `turn_start`.
   */
  cancelled: boolean;
  /**
   * Drops the request when `turn_start` keeps the cancel waiting too long.
   */
  grace?: ReturnType<typeof setTimeout>;
}

/**
 * How a turn's exchange ended for the view: shown as the server has it, rolled back, or still
 * running server-side (the view watches it).
 */
type Verdict = "settled" | "rolled_back" | "running";

function sleep(ms: number): Promise<void> {
  return new Promise(resolve => {
    setTimeout(resolve, ms);
  });
}

// Run a host callback; one that throws is reported — through the platform's error reporting
// where there is one (every browser), else by an asynchronous rethrow — and the client carries on.
function isolate(callback: () => void): void {
  try {
    callback();
  } catch (error) {
    const { reportError: platform } = globalThis as { reportError?: (error: unknown) => void };

    if (platform) {
      platform(error);
    } else {
      queueMicrotask(() => {
        throw error;
      });
    }
  }
}

function sessionPath(id: string): string {
  return `/sessions/${encodeURIComponent(id)}`;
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

// A refusal naming a model the server no longer offers: the status the view chose from is stale.
function modelUnavailable(error: unknown): boolean {
  return error instanceof TransportError && error.code === "model_unavailable";
}

function usageOf(context: SessionContext): ContextUsage | null {
  const {
    tokens,
    window,
    source
  } = context;

  return tokens !== null && window !== null
    ? {
        used: tokens,
        max: window,
        source: source ?? "estimated"
      }
    : null;
}

// What the host has heard of is kept by conversation: a call's id is unique within one.
function heardKey(sessionId: string, toolCallId: string): string {
  return JSON.stringify([sessionId, toolCallId]);
}

// The tool part a settled call's frame addresses, searched from the newest message back.
function toolPartOf(messages: UiMessage[], toolCallId: string): ToolPart | undefined {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];

    if (message?.role === "assistant") {
      const part = message.parts.findLast(candidate => candidate.type === "tool" && candidate.tool_call_id === toolCallId);

      if (part?.type === "tool") {
        return part;
      }
    }
  }

  return undefined;
}

export function createAssistantClient(
  adapters: AssistantClientAdapters,
  options: AssistantClientOptions = {}
): AssistantClient {
  const reconcilePause = options.reconcilePauseMs ?? 800;
  const cancelGrace = options.cancelGraceMs ?? CANCEL_GRACE_MS;
  let state = INITIAL_STATE;
  const listeners = new Set<() => void>();
  const frameListeners = new Set<(entry: FrameLogEntry) => void>();
  let running: RunningTurn | null = null;
  // The turn the view watches run without its stream, by the message that started it (what a
  // stop names).
  let observed: string | null = null;
  // Cuts the watch's pause short: a stop wants the watched turn's end read now.
  let wakeWatch: (() => void) | null = null;
  // The card the stream said was resolved last.
  let resolvedInteraction: string | null = null;
  let warnedProtocol = false;
  // The view's generation: bumped by every view change, so late async results can tell they
  // belong to a view that is gone.
  let view = 0;
  // Bumped by every session opening, so a slower one cannot land over a later one.
  let navigations = 0;
  // The calls whose end is no news: told to the host, or ended when their conversation was opened.
  const heard = new Set<string>();

  function setState(patch: Partial<AssistantClientState>): void {
    state = { ...state, ...patch };

    for (const listener of listeners) {
      isolate(listener);
    }
  }

  // Resolves once the state satisfies `condition`.
  function until(condition: () => boolean): Promise<void> {
    return new Promise(resolve => {
      const check = (): void => {
        if (!condition()) {
          return;
        }

        listeners.delete(check);
        resolve();
      };

      listeners.add(check);
      check();
    });
  }

  // Hand messages back to the user (the composer restores them).
  function handBack(messages: QueuedMessage[]): void {
    if (messages.length > 0) {
      setState({ handedBack: [...state.handedBack, ...messages] });
    }
  }

  // The watch's pause; resolves whether a stop cut it short.
  function watchPause(ms: number): Promise<boolean> {
    return new Promise(resolve => {
      const timer = setTimeout(() => {
        wakeWatch = null;
        resolve(false);
      }, ms);

      wakeWatch = () => {
        clearTimeout(timer);
        wakeWatch = null;
        resolve(true);
      };
    });
  }

  function logFrame(entry: FrameLogEntry): void {
    for (const listener of frameListeners) {
      isolate(() => listener(entry));
    }
  }

  // A fresh view, keeping what outlives views (the status, the model picked): what was queued in
  // the old one goes back to the user rather than out into the new one.
  function viewReset(): AssistantClientState {
    return {
      ...INITIAL_STATE,
      compactingSession: state.compactingSession,
      assistant: state.assistant,
      model: state.model,
      handedBack: [...state.handedBack, ...state.queue]
    };
  }

  function raise(notice: AssistantNotice): void {
    setState({ notice });

    const { notify } = adapters;

    if (notify) {
      isolate(() => notify(notice));
    }
  }

  function unauthorized(error: unknown): void {
    const handler = adapters.onUnauthorized;

    if (handler && error instanceof TransportError && error.status === 401) {
      isolate(() => handler(error));
    }
  }

  function fail(code: AssistantNoticeCode, error: unknown): void {
    // An expired authentication is the host's to handle (onUnauthorized saw it).
    if (adapters.onUnauthorized && error instanceof TransportError && error.status === 401) {
      return;
    }

    raise({ code, error });
  }

  function checkProtocol(response: Response): void {
    const header = response.headers.get(PROTOCOL_HEADER);

    if (!warnedProtocol && header !== null && Number(header) !== PROTOCOL_VERSION) {
      warnedProtocol = true;
      raise({ code: "protocol_mismatch" });
    }
  }

  // One request's JSON answer; a 401 reaches the host first.
  async function call<T>(path: string, init: TransportInit): Promise<T> {
    const response = await adapters.transport(path, init);

    checkProtocol(response);

    try {
      return await request<T>(response);
    } catch (error) {
      unauthorized(error);
      throw error;
    }
  }

  // A session read that bypasses every cache (reconciliation needs the server's word).
  async function readSession(id: string): Promise<SessionDetail> {
    return await call<SessionDetail>(sessionPath(id), { method: "GET" });
  }

  async function readStatus(): Promise<AssistantStatus | null> {
    try {
      const report = await call<AssistantStatus>("/status", { method: "GET" });

      setState({ assistant: report });

      return report;
    } catch {
      return null;
    }
  }

  function invalidate(id: string): void {
    isolate(() => adapters.sessionCache?.invalidateSession(id));
    isolate(() => adapters.sessionCache?.invalidateSessions());
  }

  // One frame's effect on the client state besides the messages.
  function observe(frame: Frame): void {
    switch (frame.type) {
      case "turn_start": {
        if (running) {
          // The server's word on which session the turn runs in.
          running.started = true;
          running.sessionId = frame.session_id;

          if (running.cancelled) {
            // A stop pressed before the server started the turn: now it has a name.
            clearTimeout(running.grace);
            void deliverCancel(running, frame.session_id, running.messageId);
          }
        }

        setState({ status: "streaming", sessionId: frame.session_id });
        break;
      }

      case "usage": {
        setState({
          usage: {
            used: frame.used,
            max: frame.max,
            source: frame.source
          }
        });
        break;
      }

      case "compaction_start": {
        setState({ compacting: true });
        break;
      }

      case "compaction_end": {
        setState({ compacting: false });
        break;
      }

      case "retry": {
        setState({
          retry: {
            attempt: frame.attempt,
            maxAttempts: frame.max_attempts,
            delayMs: frame.delay_ms,
            code: frame.code
          }
        });
        break;
      }

      case "step_start": {
        if (state.retry) {
          setState({ retry: null });
        }

        break;
      }

      case "interaction_request": {
        setState({
          pendingInteraction: {
            id: frame.id,
            toolCallId: frame.tool_call_id,
            kind: frame.kind,
            name: frame.name,
            payload: frame.payload
          },
          answering: false
        });
        break;
      }

      case "interaction_resolved": {
        resolvedInteraction = frame.id;

        if (state.pendingInteraction?.id === frame.id) {
          setState({ pendingInteraction: null, answering: false });
        }

        break;
      }

      case "data": {
        const { onData } = adapters;

        if (onData) {
          isolate(() => onData({
            toolCallId: frame.tool_call_id,
            dataType: frame.data_type,
            payload: frame.payload
          }));
        }

        break;
      }

      default: {
        break;
      }
    }
  }

  // Tell the host of a call's end, unless it has heard of it.
  function report(sessionId: string, result: ToolResult): void {
    const { onToolResult } = adapters;
    const key = heardKey(sessionId, result.toolCallId);

    if (onToolResult && !heard.has(key)) {
      heard.add(key);
      isolate(() => onToolResult(result));
    }
  }

  // Show the server's record of the view's conversation in place of its messages, and tell of
  // each call it shows ended that the host has not heard of.
  function showRecord(detail: SessionDetail, patch: Partial<AssistantClientState> = {}): void {
    setState({
      ...patch,
      messages: detail.messages,
      usage: usageOf(detail.context) ?? state.usage
    });
    reportRecord(detail);
  }

  function reportRecord(detail: SessionDetail): void {
    for (const part of endedCalls(detail)) {
      report(detail.id, {
        toolCallId: part.tool_call_id,
        name: part.name,
        input: part.input,
        state: part.state,
        summary: part.summary ?? ""
      });
    }
  }

  // A settled call, reported to the host with the input it ran on.
  function reportToolResult(frame: Frame, messages: UiMessage[]): void {
    const { sessionId } = state;
    let settled: ToolState | null = null;

    switch (frame.type) {
      case "tool_output_available": {
        settled = "output_available";
        break;
      }

      case "tool_output_error": {
        settled = "output_error";
        break;
      }

      case "tool_output_denied": {
        settled = "output_denied";
        break;
      }

      case "tool_output_unknown": {
        settled = "output_unknown";
        break;
      }

      case "tool_output_interrupted": {
        settled = "interrupted";
        break;
      }

      default: {
        break;
      }
    }

    if (sessionId === null || settled === null || !("summary" in frame)) {
      return;
    }

    report(sessionId, {
      toolCallId: frame.id,
      name: frame.name,
      input: toolPartOf(messages, frame.id)?.input ?? null,
      state: settled,
      summary: frame.summary
    });
  }

  // Read a turn's stream to its end, reporting each new reduction to `track`. Resolves whether
  // the server's `finish` arrived.
  async function stream(
    response: Response,
    reduction: TurnReduction,
    generation: number,
    track: (reduction: TurnReduction) => void
  ): Promise<boolean> {
    const reader = response.body?.getReader();

    if (!reader) {
      throw new Error("this environment cannot read streaming responses");
    }

    const decoder = new TextDecoder();
    const parser = new SseDataParser();
    let current = reduction;
    let finished = false;

    try {
      while (!finished) {
        const { done, value } = await reader.read();

        if (done) {
          break;
        }

        const payloads = parser.push(decoder.decode(value, { stream: true }));

        for (const payload of payloads) {
          const frame = parseFrame(payload);

          if (frame !== null && generation === view && !finished) {
            logFrame({
              kind: "frame",
              frame,
              at: Date.now()
            });
            observe(frame);
            current = applyFrame(current, frame);
            track(current);
            setState({ messages: current.messages });
            reportToolResult(frame, current.messages);
            finished = frame.type === "finish";
          }
        }
      }
    } finally {
      // Whatever ended the read, release the connection.
      await reader.cancel().catch(() => undefined);

      if (generation === view) {
        logFrame({
          kind: "end",
          finished,
          at: Date.now()
        });
      }
    }

    return finished;
  }

  // Whether a send whose request got no answer landed: `null` when the server cannot say. The
  // session's latest ids settle the common case; when neither names the message — another tab's
  // turn may have followed it — only the record itself can tell, and only its 404 means "never".
  async function landedOf(sessionId: string, messageId: string): Promise<boolean | null> {
    try {
      const detail = await readSession(sessionId);

      if (detail.last_message_id === messageId || detail.turn_message_id === messageId) {
        return true;
      }

      await call<MessageRecord>(`${sessionPath(sessionId)}/messages/${encodeURIComponent(messageId)}`, { method: "GET" });

      return true;
    } catch (error) {
      return error instanceof TransportError && error.status === 404 ? false : null;
    }
  }

  // Show the server's record of the session the view shows, when something another view of it
  // started changed it (a compaction begun before the view was reopened).
  async function refreshView(sessionId: string): Promise<void> {
    const generation = view;

    try {
      const detail = await readSession(sessionId);

      if (generation === view && state.status === "idle" && !detail.turn_active) {
        showRecord(detail);
      }
    } catch {
      // The view's next read shows it.
    }
  }

  // The stream broke before `finish`: show what the server recorded — or, while a turn still
  // runs there, leave the view to watch it.
  async function reconcile(
    sessionId: string,
    messageId: string,
    reduction: TurnReduction,
    generation: number
  ): Promise<Verdict> {
    for (let attempt = 0; attempt < RECONCILE_ATTEMPTS; attempt += 1) {
      await sleep(reconcilePause);

      if (generation !== view) {
        return "settled";
      }

      try {
        const detail = await readSession(sessionId);

        if (generation !== view) {
          return "settled";
        }

        if (!(detail.turn_active && detail.turn_message_id === messageId)) {
          // This turn is recorded (another may run by now: the watch shows it when it ends).
          showRecord(detail);
        }

        observed = detail.turn_active ? detail.turn_message_id : null;

        return detail.turn_active ? "running" : "settled";
      } catch {
        // Unreachable still: read again within the budget.
      }
    }

    if (generation === view) {
      setState({ messages: appendNotice(settleInterrupted(reduction), "outcome_unknown").messages });
    }

    return "settled";
  }

  // A turn runs server-side without this view's stream: read the session back until it ends,
  // then show its record.
  async function watch(sessionId: string, generation: number): Promise<void> {
    let pause = reconcilePause;

    for (;;) {
      const woken = await watchPause(pause);

      if (generation !== view) {
        return;
      }

      try {
        const detail = await readSession(sessionId);

        if (generation !== view) {
          return;
        }

        if (!detail.turn_active) {
          observed = null;
          showRecord(detail, { status: "idle", cancelling: false });

          return;
        }

        observed = detail.turn_message_id;
      } catch (error) {
        if (error instanceof TransportError && [401, 403, 404].includes(error.status)) {
          // Gone, or no longer the caller's to read: nothing left to watch.
          if (generation === view) {
            observed = null;
            setState({ status: "idle", cancelling: false });
          }

          return;
        }
      }

      // A stop was delivered: its end is near, so read at the first pace again.
      pause = woken ? reconcilePause : Math.min(pause * 2, MAX_WATCH_PAUSE_MS);
    }
  }

  // Ask the server to stop the turn `messageId` started; the view settles when the turn's end
  // arrives — on its stream, or at the watch's next read.
  async function deliverCancel(turn: RunningTurn | null, sessionId: string, messageId: string): Promise<void> {
    try {
      await call<CancelResponse>(`${sessionPath(sessionId)}/cancel`, {
        method: "POST",
        body: { message_id: messageId } satisfies CancelRequest
      });
    } catch (error) {
      // Only the turn it was for: one that followed is none of its business.
      if (turn ? running !== turn : observed !== messageId) {
        return;
      }

      fail("cancel_failed", error);

      if (turn) {
        // Dropping the stream still ends the turn server-side.
        turn.controller.abort();
      } else {
        setState({ cancelling: false });
      }

      return;
    }

    if (!turn) {
      wakeWatch?.();
    }
  }

  async function runTurn(text: string, sendOptions: SendOptions): Promise<SendResolution> {
    const generation = view;
    const messageId = nanoid();
    // A new conversation's id is minted here, so a send whose response is lost stays
    // reconcilable by reading the session.
    const sessionId = state.sessionId ?? nanoid();
    const isNew = state.sessionId === null;
    const attachments = sendOptions.attachments ?? [];
    const reduction = startTurn(state.messages, userMessage(text, attachments));
    const turn: RunningTurn = {
      controller: new AbortController(),
      sessionId,
      messageId,
      started: false,
      cancelled: false
    };
    // The turn as streamed so far — what a broken stream's notice attaches to.
    let latest = reduction;

    running = turn;
    setState({
      status: "sending",
      sessionId,
      messages: reduction.messages,
      retry: null,
      cancelling: false,
      notice: null
    });

    // The send provably never landed: its message leaves the view and goes back to the user.
    function rollBack(): void {
      setState({
        messages: reduction.messages.slice(0, reduction.userIndex),
        sessionId: isNew ? null : sessionId
      });
      handBack([
        {
          id: messageId,
          text,
          options: sendOptions
        }
      ]);
    }

    // No answer said whether the send landed (a network failure, a gateway's error, a cancel
    // before the server started the turn): only the server's record can.
    async function settleUnanswered(error: unknown): Promise<Verdict> {
      await sleep(reconcilePause);

      if (generation !== view) {
        return "settled";
      }

      const landed = await landedOf(sessionId, messageId);

      if (generation !== view) {
        return "settled";
      }

      if (landed === false) {
        rollBack();

        if (!turn.cancelled) {
          fail("send_never_landed", error);
        }

        return "rolled_back";
      }

      if (turn.cancelled) {
        // The stop's wait ran out and dropped a request the server had in fact started: deliver
        // it now, so the turn stops as cancelled rather than when it notices the dropped stream.
        await call<CancelResponse>(`${sessionPath(sessionId)}/cancel`, {
          method: "POST",
          body: { message_id: messageId } satisfies CancelRequest
        }).catch(() => undefined);
      }

      return await reconcile(sessionId, messageId, reduction, generation);
    }

    async function exchange(): Promise<Verdict> {
      const body: ChatRequest = {
        session_id: sessionId,
        message_id: messageId,
        message: text,
        ...(attachments.length > 0) && { attachments },
        ...sendOptions.context !== undefined && { context: sendOptions.context },
        ...sendOptions.model !== undefined && { model: sendOptions.model }
      };
      let response: Response;

      try {
        response = await adapters.transport("/chat", {
          method: "POST",
          body,
          signal: turn.controller.signal
        });
      } catch (error) {
        return generation === view ? await settleUnanswered(error) : "settled";
      }

      checkProtocol(response);

      if (!response.ok) {
        const refusal: unknown = await request<never>(response).catch((error: unknown) => error);

        unauthorized(refusal);

        // A client error, or drawboy's own refusal (it carries the protocol header — a 500
        // included: drawboy answers before the turn records anything): the turn was never
        // started. A gateway's 5xx says nothing about the server behind it.
        if (response.status >= 500 && !response.headers.has(PROTOCOL_HEADER)) {
          return generation === view ? await settleUnanswered(refusal) : "settled";
        }

        if (generation === view) {
          rollBack();

          if (!turn.cancelled) {
            fail(modelUnavailable(refusal) ? "model_unavailable" : "send_rejected", refusal);
          }
        }

        if (modelUnavailable(refusal)) {
          // The model was withdrawn since the status was read: read what is on offer now.
          void readStatus();
        }

        return "rolled_back";
      }

      try {
        const finished = await stream(response, reduction, generation, next => {
          latest = next;
        });

        return finished || generation !== view ? "settled" : await reconcile(turn.sessionId, messageId, latest, generation);
      } catch {
        return generation === view ? await reconcile(turn.sessionId, messageId, latest, generation) : "settled";
      }
    }

    let verdict: Verdict = "settled";

    try {
      verdict = await exchange();
    } finally {
      clearTimeout(turn.grace);

      if (running === turn) {
        running = null;
      }

      // A view that moved on manages its own state.
      if (generation === view) {
        setState({
          status: verdict === "running" ? "observing" : "idle",
          compacting: false,
          retry: null,
          cancelling: verdict === "running" && state.cancelling,
          pendingInteraction: null,
          answering: false
        });
      }

      invalidate(turn.sessionId);
    }

    if (verdict === "running" && generation === view) {
      await watch(turn.sessionId, generation);
    }

    return verdict === "rolled_back" ? "rolled_back" : "completed";
  }

  // Answer the waiting card; resolves whether the answer went through. The card stays, inert, from
  // here on: the stream lets it go, and only an answer that did not land makes it answerable again.
  async function answerCard(answer: InteractionAnswer): Promise<boolean> {
    const pending = state.pendingInteraction;
    const { sessionId } = state;

    if (!pending || sessionId === null || state.answering) {
      return false;
    }

    setState({ answering: true });

    const turn = running;
    const generation = view;

    const landed = (): boolean => {
      const recorded = toolPartOf(state.messages, pending.toolCallId);

      return resolvedInteraction === pending.id || (recorded !== undefined && holdsAnswer(recorded, answer));
    };

    const delivery = await deliverAnswer({
      post: () => call<AnswerResponse>(
        `${sessionPath(sessionId)}/interactions/${encodeURIComponent(pending.id)}`,
        { method: "POST", body: answer }
      ),
      landed,
      told: () => until(() => landed() || generation !== view || (running !== turn && state.status !== "observing")),
      pause: () => sleep(reconcilePause),
      attempts: ANSWER_ATTEMPTS
    });

    if (delivery.outcome === "landed") {
      return true;
    }

    if (delivery.outcome === "failed" && state.pendingInteraction?.id === pending.id) {
      setState({ answering: false });
    }

    fail("interaction_failed", delivery.error);

    return false;
  }

  // Decline the waiting approval with what the user says instead. Words that do not go through go
  // back to the user.
  async function decline(words: string, sendOptions: SendOptions): Promise<SendResolution> {
    if (await answerCard({ approved: false, words })) {
      return "answered";
    }

    handBack([
      {
        id: nanoid(),
        text: words,
        options: sendOptions
      }
    ]);

    return "rolled_back";
  }

  // Run a turn now, and whatever waits behind it after.
  async function sendNow(text: string, sendOptions: SendOptions): Promise<SendResolution> {
    const resolution = await runTurn(text, sendOptions);

    drainQueue();

    return resolution;
  }

  // The options a message goes out with: the model it goes to is the one shown as it is sent — a
  // queued message keeps it.
  function addressed(sendOptions: SendOptions): SendOptions {
    const model = sendOptions.model ?? currentModel(state)?.id;

    return model === undefined ? sendOptions : { ...sendOptions, model };
  }

  // Whether a message cannot go out from this view, whatever it says.
  function closed(): boolean {
    return state.loadingSession || (state.compactingSession !== null && state.compactingSession === state.sessionId);
  }

  // Send the next queued message, if the view is idle.
  function drainQueue(): void {
    const [next, ...rest] = state.queue;

    if (!next || state.status !== "idle" || state.loadingSession) {
      return;
    }

    setState({ queue: rest });
    void runTurn(next.text, next.options).then(drainQueue);
  }

  // Tear down the running turn for a view change: the server commits what it had.
  function leaveView(): void {
    view += 1;
    running?.controller.abort();
    running = null;
    observed = null;
  }

  return {
    getState: () => state,

    subscribe: listener => {
      listeners.add(listener);

      return () => {
        listeners.delete(listener);
      };
    },

    send: async (text, sendOptions = {}) => {
      const trimmed = text.trim();
      const wordsAlone = (sendOptions.attachments ?? []).length === 0;

      if ((trimmed === "" && wordsAlone) || closed()) {
        return "refused";
      }

      if (wordsAlone && answersApproval(state)) {
        return await decline(trimmed, sendOptions);
      }

      const options = addressed(sendOptions);

      if (state.status !== "idle") {
        setState({
          queue: [
            ...state.queue,
            {
              id: nanoid(),
              text: trimmed,
              options
            }
          ]
        });

        return "queued";
      }

      return await sendNow(trimmed, options);
    },

    askAgain: async context => {
      const question = state.messages.findLast(message => message.role === "user");
      const sent = question === undefined ? null : sentAs(question);

      if (sent === null || state.status !== "idle" || closed()) {
        return "refused";
      }

      return await sendNow(sent.text, addressed({ attachments: sent.attachments, ...context !== undefined && { context } }));
    },

    fillDraft: text => {
      if (text.trim() !== "") {
        handBack([
          {
            id: nanoid(),
            text,
            options: {}
          }
        ]);
      }
    },

    dequeue: id => {
      setState({ queue: state.queue.filter(message => message.id !== id) });
    },

    cancel: async () => {
      if (state.status === "idle" || state.cancelling) {
        return;
      }

      const turn = running;
      const sessionId = turn?.sessionId ?? state.sessionId;
      const messageId = turn?.messageId ?? observed;

      // What waited behind the stopped turn goes back to the user now, not when the stop lands.
      handBack(state.queue);
      setState({ cancelling: true, queue: [] });

      if (turn && !turn.started) {
        // The server has not started the turn yet (or its start is in flight): the stop waits
        // for `turn_start`, which names the turn — a dropped request would read as a client
        // that left. A server that stays silent has the request dropped after all, and whether
        // the send landed is read back.
        turn.cancelled = true;
        turn.grace = setTimeout(() => {
          if (!turn.started) {
            turn.controller.abort();
          }
        }, cancelGrace);

        return;
      }

      if (sessionId !== null && messageId !== null) {
        await deliverCancel(turn, sessionId, messageId);
      }
    },

    takeHandedBack: () => {
      const { handedBack } = state;

      if (handedBack.length > 0) {
        setState({ handedBack: [] });
      }

      return handedBack;
    },

    selectModel: id => {
      if (id !== state.model) {
        setState({ model: id });
      }
    },

    newSession: () => {
      leaveView();
      setState(viewReset());
    },

    openSession: async id => {
      if (id === state.sessionId && state.status !== "idle") {
        // The view already shows this session live.
        return;
      }

      // The view stays whole — its stream, its card, its queue — until the conversation to show
      // has loaded: a load that fails leaves the user where they were.
      const navigation = ++navigations;
      const generation = view;

      setState({ loadingSession: true });

      let detail: SessionDetail;

      try {
        detail = adapters.sessionCache
          ? await adapters.sessionCache.fetchSession(id)
          : await readSession(id);
      } catch (error) {
        if (navigation === navigations && generation === view) {
          setState({ loadingSession: false });
          fail("session_load_failed", error);
          // What waited while the view was loading goes out after all.
          drainQueue();
        }

        return;
      }

      if (navigation !== navigations || generation !== view) {
        return;
      }

      // The view's own conversation read again: what ended since is news. Another's calls that
      // ended before it was opened are not.
      const readAgain = detail.id === state.sessionId;

      leaveView();

      if (!readAgain) {
        for (const part of endedCalls(detail)) {
          heard.add(heardKey(detail.id, part.tool_call_id));
        }
      }

      const opened = view;

      observed = detail.turn_active ? detail.turn_message_id : null;

      // The conversation goes on with the model it last ran on, while that one is offered (the
      // status may not be read yet: the send finds out).
      const resumed = detail.model !== null && (state.assistant?.models.some(choice => choice.id === detail.model) ?? true);

      setState({
        ...viewReset(),
        sessionId: detail.id,
        messages: detail.messages,
        usage: usageOf(detail.context),
        status: detail.turn_active ? "observing" : "idle",
        model: (resumed ? detail : state).model
      });

      if (readAgain) {
        reportRecord(detail);
      }

      if (detail.turn_active) {
        await watch(detail.id, opened);
        drainQueue();
      }
    },

    answerInteraction: async answer => {
      await answerCard(answer);
    },

    compactSession: async () => {
      const { sessionId } = state;

      if (sessionId === null || state.status !== "idle" || state.compactingSession !== null || state.loadingSession) {
        return;
      }

      setState({ compactingSession: sessionId });

      // The fold is sized for the model the next turn runs on.
      const model = currentModel(state)?.id;
      const generation = view;

      try {
        const result = await call<CompactResponse>(
          `${sessionPath(sessionId)}/compact`,
          { method: "POST", body: model === undefined ? undefined : { model } satisfies CompactRequest }
        );

        invalidate(sessionId);

        if (generation !== view) {
          // The view was left meanwhile. One showing this session again may have read the fold
          // already: it reads the server's record rather than adding the seam a second time.
          if (state.sessionId === sessionId) {
            await refreshView(sessionId);
          }

          return;
        }

        if (result.compacted && result.mode !== null) {
          const seam: UiMessage = result.memo === null
            ? { role: "compaction", mode: result.mode }
            : {
                role: "compaction",
                mode: result.mode,
                memo: result.memo
              };

          setState({
            messages: [...state.messages, seam],
            usage: usageOf(result.context) ?? state.usage
          });
        } else {
          raise({ code: "compact_noop" });
        }
      } catch (error) {
        if (state.sessionId === sessionId) {
          fail(modelUnavailable(error) ? "model_unavailable" : "compact_failed", error);
        }

        if (modelUnavailable(error)) {
          void readStatus();
        }
      } finally {
        if (state.compactingSession === sessionId) {
          setState({ compactingSession: null });
        }
      }
    },

    deleteSession: async id => {
      try {
        await call<undefined>(sessionPath(id), { method: "DELETE" });
      } catch (error) {
        fail("delete_failed", error);

        return false;
      }

      invalidate(id);

      if (state.sessionId === id) {
        leaveView();
        setState(viewReset());
      }

      return true;
    },

    refreshStatus: readStatus,

    fetchSessions: async (cursor, limit) => {
      const query = new URLSearchParams();

      if (cursor !== undefined) {
        query.set("cursor", cursor);
      }

      if (limit !== undefined) {
        query.set("limit", String(limit));
      }

      const suffix = query.size > 0 ? `?${query.toString()}` : "";

      return await call<SessionList>(`/sessions${suffix}`, { method: "GET" });
    },

    dismissNotice: () => {
      if (state.notice !== null) {
        setState({ notice: null });
      }
    },

    subscribeFrames: listener => {
      frameListeners.add(listener);

      return () => {
        frameListeners.delete(listener);
      };
    },

    readSession
  };
}
