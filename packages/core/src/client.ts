// The assistant client: a framework-free subscription store (hand-rolled listener set — bind it
// to React with useSyncExternalStore, or to anything else) around the chat protocol, carrying
// the full send-outcome reconciliation ported from heddle's production console: a transport
// failure never guesses — it classifies the send against the server by the identity it minted.

import type {
  AssistantStatus,
  ChatAttachment,
  CompactResponse,
  ConfigResponse,
  ContextUsage,
  Frame,
  PendingInteraction,
  SessionDetail,
  SessionSummary,
  UiMessage
} from "./protocol";
import type { TurnReduction } from "./reducer";

import { nanoid } from "nanoid";

import { parseFrame } from "./protocol";
import {
  appendClientPart,
  applyFrame,
  finalizeTurn,
  insertCompactionSeam,
  startTurn,
  userMessage
} from "./reducer";
import { SseDataParser } from "./sse";

/**
 * What the host wires the client to. Only `transport` is mandatory — it owns the base URL and
 * auth (attach headers, handle cookies); everything else degrades gracefully when absent.
 */
export interface AssistantClientAdapters {
  /**
   * Perform one HTTP request against the assistant mount. `path` is mount-relative
   * (`/chat`, `/sessions/{id}`, …); the adapter prepends its base URL and returns the raw
   * `Response` (the chat stream is consumed from `response.body`).
   */
  transport: (path: string, init: TransportInit) => Promise<Response>;
  /**
   * Session-detail caching seam (a TanStack Query host wires its client here). Absent = fetch
   * through `transport` with no cache.
   */
  sessionCache?: {
    fetchSession: (id: string) => Promise<SessionDetail>;
    invalidateSession: (id: string) => void;
    invalidateSessions: () => void;
  };
  /**
   * Surface a user-facing notice (toast). Codes, not prose — the host localizes.
   */
  notify?: (notice: AssistantNotice) => void;
  /**
   * Called with every failed request error; return `true` when the host consumed it as an
   * auth expiry (the client then skips its own notice for that failure).
   */
  onUnauthorized?: (error: unknown) => boolean;
  /**
   * Called after every settled tool (name + terminal state) — the host's query-invalidation
   * seam, replacing heddle's WRITE_TOOL_STALE_ROOTS table: map tool names to whatever caches
   * they stale.
   */
  onToolResult?: (result: { name: string; state: "output_available" | "output_error" | "output_denied" }) => void;
  /**
   * Called for every host `data` extension frame, alongside its part in the transcript.
   */
  onData?: (dataType: string, payload: unknown) => void;
}

export interface TransportInit {
  method: "GET" | "POST" | "PUT" | "DELETE";
  body?: unknown;
  signal?: AbortSignal;
}

/**
 * A user-facing notice, by code — the host's locale renders it.
 */
export interface AssistantNotice {
  code:
    | "send_rejected"
    | "send_never_landed"
    | "session_load_failed"
    | "interaction_failed"
    | "compact_failed"
    | "compact_noop";
  error?: unknown;
}

/**
 * The client's whole observable state — one immutable snapshot per change.
 */
export interface AssistantClientState {
  sessionId: string | null;
  messages: UiMessage[];
  status: "idle" | "streaming";
  usage: ContextUsage | null;
  /**
   * The streaming turn's auto-compaction indicator (view-scoped, resets with the view).
   */
  compacting: boolean;
  /**
   * The id of the session whose MANUAL compaction request is in flight, or null. Keyed to the
   * session — never the view — because the request holds that session's server-side turn lease
   * for its whole round trip: the gate must survive view switches, and only the request's own
   * settlement releases it. Manual compaction is single-flight.
   */
  compactingSession: string | null;
  /**
   * Whether a stored session is being loaded into the panel. Sends are refused while this is
   * up: the panel still shows (and `sessionId` still names) the PREVIOUS session, so a send
   * would target it — and the arriving load would then overwrite the streaming turn.
   */
  loadingSession: boolean;
  pendingInteraction: PendingInteraction | null;
}

/**
 * What a send resolves to — see {@link AssistantClient.send}.
 */
export type SendResolution = "completed" | "rolled_back" | "refused";

export interface SendOptions {
  /**
   * Inline image attachments (the host gates on the status probe's `vision`).
   */
  attachments?: ChatAttachment[];
  /**
   * Data URLs for the optimistic transcript rendering of the attachments, in order.
   */
  attachmentPreviews?: string[];
  /**
   * The opaque host context payload for this turn.
   */
  context?: unknown;
}

const INITIAL_STATE: AssistantClientState = {
  sessionId: null,
  messages: [],
  status: "idle",
  usage: null,
  compacting: false,
  compactingSession: null,
  loadingSession: false,
  pendingInteraction: null
};

/**
 * After a transport failure with no server verdict, classify the send against the server by
 * the identity it minted (`client_message_id`, echoed back by the session detail — text
 * matching cannot tell repeated or image-only sends apart, and would misattribute another
 * tab's turn or a manual compaction's lease to this send): "active" — the RUNNING turn is this
 * send's; "delivered" — this send's id has durably committed into the transcript; "absent" —
 * the server answered and attributes neither to this send, so it provably never landed — safe
 * to roll back; "unknown" — the server stayed unreachable. The interrupted commit follows the
 * server NOTICING the disconnect, hence the pause before each probe.
 */
async function classifySendOutcome(
  fetchDetail: () => Promise<SessionDetail>,
  messageId: string,
  pauseMs: number
): Promise<"delivered" | "active" | "absent" | "unknown"> {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    await new Promise(resolve => {
      setTimeout(resolve, pauseMs);
    });

    try {
      const detail = await fetchDetail();

      if (detail.turn_active && detail.turn_message_id === messageId) {
        return "active";
      }

      if (detail.last_message_id === messageId) {
        return "delivered";
      }

      return "absent";
    } catch {
      // Still unreachable (or the session vanished): probe again within the budget.
    }
  }

  return "unknown";
}

/**
 * A non-2xx response, carrying the status for the host's auth handling.
 */
export class TransportError extends Error {
  readonly status: number;

  constructor(status: number, message: string) {
    super(message);
    this.name = "TransportError";
    this.status = status;
  }
}

async function requestJson<T>(
  adapters: AssistantClientAdapters,
  path: string,
  init: TransportInit
): Promise<T> {
  const response = await adapters.transport(path, init);

  if (!response.ok) {
    const body = await response.text().catch(() => "");

    throw new TransportError(response.status, body || `request failed with ${response.status}`);
  }

  if (response.status === 204) {
    return undefined as T;
  }

  return await response.json() as T;
}

export interface AssistantClient {
  getState: () => AssistantClientState;
  // Subscribe to state changes; returns the unsubscribe. Listener sets are hand-rolled — no
  // store library — so the client stays dependency-free.
  subscribe: (listener: () => void) => () => void;

  /**
   * Run one chat turn. Resolves `"rolled_back"` only when the turn provably does not exist
   * server-side — the server refused it before the stream began, or a transport failure was
   * reconciled against the server and the message is confirmed absent — AND the originating
   * view is still open: then the optimistic messages were rolled back and the caller should
   * restore the draft. `"refused"` = the client itself refused to start (already streaming,
   * loading, compaction lease held, empty message). Every other outcome resolves `"completed"`
   * and restores nothing — a failed send must never leak into another session's view or
   * composer.
   */
  send: (text: string, options?: SendOptions) => Promise<SendResolution>;
  /**
   * Cancel the in-flight turn (the server keeps completed rounds).
   */
  cancel: () => void;
  /**
   * Start a fresh conversation (cancels a streaming turn first).
   */
  newSession: () => void;
  /**
   * Load a stored conversation into the panel (cancels a streaming turn first).
   */
  openSession: (id: string) => Promise<void>;
  /**
   * Answer the pending interaction card (approval verdict or question answers). Clears the
   * card synchronously — double submission must be impossible; a delivery failure restores it.
   */
  answerInteraction: (response: Record<string, unknown>) => void;
  /**
   * Manually compact the active conversation (single-flight, session-keyed).
   */
  compactSession: () => Promise<void>;

  /**
   * `GET /status` — the feature/vision probe.
   */
  fetchStatus: () => Promise<AssistantStatus>;
  /**
   * `GET /sessions` — the lean listing.
   */
  fetchSessions: () => Promise<SessionSummary[]>;
  /**
   * `DELETE /sessions/{id}`; resets the view when it was the open session.
   */
  deleteSession: (id: string) => Promise<void>;
  /**
   * `GET /config` — the provider-configuration read (the model switcher's data).
   */
  fetchConfig: () => Promise<ConfigResponse>;
  /**
   * `PUT /config/state` with `{active}` — the one-click provider switch.
   */
  setActiveProvider: (provider: string) => Promise<ConfigResponse>;
}

/**
 * How long reconciliation waits before each probe (exposed for tests).
 */
export interface AssistantClientOptions {
  reconcileProbePauseMs?: number;
}

export function createAssistantClient(
  adapters: AssistantClientAdapters,
  options: AssistantClientOptions = {}
): AssistantClient {
  const probePause = options.reconcileProbePauseMs ?? 800;
  let state = INITIAL_STATE;
  const listeners = new Set<() => void>();
  let abortController: AbortController | null = null;
  // Generation fence for openSession/newSession: a slow session load (or reconciliation probe)
  // resolving after a newer selection must not touch the new view.
  let openGeneration = 0;

  function setState(patch: Partial<AssistantClientState>): void {
    state = { ...state, ...patch };

    for (const listener of listeners) {
      listener();
    }
  }

  function fetchDetail(id: string): Promise<SessionDetail> {
    return adapters.sessionCache
      ? adapters.sessionCache.fetchSession(id)
      : requestJson<SessionDetail>(adapters, `/sessions/${encodeURIComponent(id)}`, { method: "GET" });
  }

  function invalidateSession(id: string): void {
    adapters.sessionCache?.invalidateSession(id);
  }

  function invalidateSessions(): void {
    adapters.sessionCache?.invalidateSessions();
  }

  /**
   * Apply one streamed frame to the client state (the reducer handles message content).
   */
  function applyStreamFrame(reduction: TurnReduction, frame: Frame): TurnReduction {
    switch (frame.type) {
      case "turn_start": {
        setState({ sessionId: frame.session_id });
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
        if (frame.failed) {
          setState({ compacting: false });
        } else {
          const next = { ...reduction, messages: insertCompactionSeam(reduction.messages) };

          setState({ compacting: false, messages: next.messages });

          return next;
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
          }
        });
        break;
      }

      case "interaction_resolved": {
        // Resolved on any replica (this tab answered, or another did): the card clears.
        if (state.pendingInteraction?.id === frame.id) {
          setState({ pendingInteraction: null });
        }

        break;
      }

      case "tool_output_available": {
        adapters.onToolResult?.({ name: frame.name, state: "output_available" });
        break;
      }

      case "tool_output_error": {
        adapters.onToolResult?.({ name: frame.name, state: "output_error" });
        break;
      }

      case "tool_output_denied": {
        adapters.onToolResult?.({ name: frame.name, state: "output_denied" });
        break;
      }

      case "data": {
        adapters.onData?.(frame.data_type, frame.payload);
        break;
      }

      default: {
        break;
      }
    }

    const next = applyFrame(reduction, frame);

    if (next.messages !== reduction.messages) {
      setState({ messages: next.messages });
    }

    return next;
  }

  async function streamTurn(
    body: unknown,
    reduction: TurnReduction,
    onAccepted: () => void
  ): Promise<void> {
    const response = await adapters.transport("/chat", {
      method: "POST",
      body,
      signal: abortController?.signal
    });

    if (!response.ok) {
      const text = await response.text().catch(() => "");

      throw new TransportError(response.status, text || `chat failed with ${response.status}`);
    }

    onAccepted();

    const reader = response.body?.getReader();

    if (!reader) {
      throw new Error("streaming responses are not supported in this environment");
    }

    const decoder = new TextDecoder();
    const parser = new SseDataParser();
    let current = reduction;

    for (;;) {
      const { done, value } = await reader.read();

      if (done) {
        break;
      }

      const payloads = parser.push(decoder.decode(value, { stream: true }));

      for (const payload of payloads) {
        const frame = parseFrame(payload);

        if (frame) {
          current = applyStreamFrame(current, frame);
        }
      }
    }
  }

  return {
    getState: () => state,

    subscribe: listener => {
      listeners.add(listener);

      return () => {
        listeners.delete(listener);
      };
    },

    send: async (text, options = {}) => {
      const trimmed = text.trim();
      const attachments = options.attachments ?? [];
      // The session-keyed gate: THIS session's manual compaction holds its server turn lease —
      // a send would 409 after the draft was already cleared.
      const compactionHoldsLease
        = state.compactingSession !== null && state.compactingSession === state.sessionId;

      if (
        state.status === "streaming"
        || state.loadingSession
        || state.compacting
        || compactionHoldsLease
        || (trimmed === "" && attachments.length === 0)
      ) {
        return "refused";
      }

      const { sessionId } = state;
      // This send's identity: persisted server-side with the turn and echoed by the session
      // detail, so a transport failure reconciles against exactly this send (never text).
      const messageId = nanoid();
      // View fence for the async reconciliation below: the probe spans seconds, and the user
      // can open another session meanwhile — every state mutation after an await must first
      // check the view generation, or A's rollback/notes would edit B's transcript.
      const generation = openGeneration;

      abortController = new AbortController();
      const reduction = startTurn(
        state.messages,
        userMessage(trimmed, options.attachmentPreviews ?? [])
      );

      setState({ status: "streaming", messages: reduction.messages });

      // Classification state for a pre-stream failure. Only a definite server verdict (a
      // non-2xx) proves the turn was refused; an accepted request (2xx headers) or a raw
      // transport failure is NOT proof — the POST may have landed, in which case the server
      // persists the turn as interrupted, and assuming refusal would resend into a duplicate.
      let accepted = false;
      let rolledBack = false;

      const rollback = () => {
        rolledBack = true;
        setState({ messages: state.messages.slice(0, -2) });
      };

      try {
        const body = {
          session_id: sessionId ?? undefined,
          client_message_id: messageId,
          message: trimmed,
          attachments: attachments.length > 0 ? attachments : undefined,
          context: options.context
        };

        await streamTurn(body, reduction, () => {
          accepted = true;
        });
      } catch (error) {
        if (abortController?.signal.aborted) {
          // Deliberate cancel: the partial turn stays (the server commits it as interrupted).
        } else if (error instanceof TransportError) {
          // The server itself refused before the stream began (a 409 from a still-held lease,
          // an auth failure, a validation error): nothing of the turn exists anywhere, so the
          // optimistic messages roll back and the caller restores the draft.
          rollback();

          if (!adapters.onUnauthorized?.(error)) {
            adapters.notify?.({ code: "send_rejected", error });
          }
        } else if (accepted) {
          // 2xx received, stream died mid-way: the turn exists, and the server commits it as
          // interrupted once it notices the disconnect. The optimistic pair stays (it matches
          // what the transcript will show) and the stored view refreshes.
          if (openGeneration === generation) {
            setState({
              messages: appendClientPart(state.messages, {
                type: "notice",
                code: "delivered_interrupted"
              })
            });
          }

          if (sessionId !== null) {
            invalidateSession(sessionId);
          }
        } else {
          // Raw transport failure before any response: result unknown. For a known session,
          // ask the server; only a provably-absent verdict may roll back — anything else keeps
          // the pair with an honest note. A fresh session has no id to probe (its turn_start
          // never arrived), so it stays at "unknown"; the finally-block's session-list refresh
          // surfaces the orphan if the server did create one.
          const verdict = sessionId === null
            ? "unknown"
            : await classifySendOutcome(() => fetchDetail(sessionId), messageId, probePause);

          if (openGeneration !== generation) {
            // The viewer moved on while the probe ran: the optimistic pair died with the old
            // view, so there is nothing to roll back or annotate here — mutating now would
            // edit the NEW view's transcript. Refresh the probed session's cache so reopening
            // it shows the server truth.
            if (sessionId !== null) {
              invalidateSession(sessionId);
            }
          } else if (verdict === "absent") {
            rollback();
            adapters.notify?.({ code: "send_never_landed", error });
          } else {
            setState({
              messages: appendClientPart(state.messages, {
                type: "notice",
                code: verdict === "active" ? "turn_still_running" : "outcome_unknown"
              })
            });

            if (sessionId !== null) {
              invalidateSession(sessionId);
            }
          }
        }
      } finally {
        // The turn is over: settle spinners, and drop a card the turn tore out from under (the
        // parked tool has already resolved as interrupted server-side). The spinner settlement
        // is unconditional — the composer must never stay locked — but the transcript
        // finalization applies only while the originating view is still up.
        setState({
          status: "idle",
          compacting: false,
          pendingInteraction: null,
          messages: openGeneration === generation ? finalizeTurn(state.messages) : state.messages
        });
        // Sends are single-flight (`status === "streaming"` refuses re-entry), so this clear
        // cannot race another send's controller.
        // eslint-disable-next-line require-atomic-updates -- single-flight by the status gate
        abortController = null;
        // The turn changed the session list (a new session, or a bumped updated_at).
        invalidateSessions();
      }

      return rolledBack ? "rolled_back" : "completed";
    },

    cancel: () => {
      abortController?.abort();
    },

    newSession: () => {
      abortController?.abort();
      openGeneration += 1;
      setState({
        sessionId: null,
        messages: [],
        usage: null,
        compacting: false,
        loadingSession: false,
        pendingInteraction: null
      });
    },

    openSession: async id => {
      abortController?.abort();
      openGeneration += 1;
      const generation = openGeneration;

      // The gate goes up synchronously: until the load lands, `sessionId` still names the
      // previous session and the composer must not send. The stream-owned `compacting` display
      // flag resets with its view; `compactingSession` deliberately does NOT — its owner is a
      // session, not a view.
      setState({ loadingSession: true, compacting: false });

      try {
        const detail = await fetchDetail(id);

        if (generation !== openGeneration) {
          // Superseded by a newer selection or a reset — which owns the gate now.
          return;
        }

        setState({
          sessionId: detail.id,
          messages: detail.messages,
          usage: detail.context.tokens !== null && detail.context.window !== null
            ? {
                used: detail.context.tokens,
                max: detail.context.window,
                source: "reported"
              }
            : null,
          compacting: false,
          loadingSession: false,
          pendingInteraction: null
        });
      } catch (error) {
        const expired = adapters.onUnauthorized?.(error) ?? false;

        if (generation === openGeneration) {
          setState({ loadingSession: false });

          if (!expired) {
            adapters.notify?.({ code: "session_load_failed", error });
          }
        }
      }
    },

    answerInteraction: response => {
      const pending = state.pendingInteraction;

      if (!pending) {
        return;
      }

      const sessionAtSend = state.sessionId;

      // Clear synchronously — the card must not accept a second click while the POST runs.
      setState({ pendingInteraction: null });
      requestJson(adapters, `/interactions/${encodeURIComponent(pending.id)}`, {
        method: "POST",
        body: response
      }).catch((error: unknown) => {
        if (!adapters.onUnauthorized?.(error)) {
          adapters.notify?.({ code: "interaction_failed", error });
        }

        // No failure means "card consumed": the server resolves a parked interaction locally
        // or relays an unknown/stale id into silence — it never 4xxes a genuinely answered
        // card. So EVERY failure here means the answer did not reach a broker and the server
        // tool is still parked: restore the card for a retry, unless the conversation moved on
        // (another card, another session) meanwhile. Should a lost-but-delivered response ever
        // produce a second answer, the relay's idempotence swallows it.
        if (state.pendingInteraction === null && state.sessionId === sessionAtSend) {
          setState({ pendingInteraction: pending });
        }
      });
    },

    compactSession: async () => {
      const { sessionId } = state;

      // `loadingSession` blocks too: mid-switch, `sessionId` still names the outgoing session —
      // compacting it would race the incoming view exactly like a send would. Manual compaction
      // is single-flight (`compactingSession !== null`), which keeps the session-keyed release
      // below exact.
      if (
        sessionId === null
        || state.status === "streaming"
        || state.compacting
        || state.compactingSession !== null
        || state.loadingSession
      ) {
        return;
      }

      // Compaction is a summarizer LLM call — seconds, plenty of time to switch sessions. The
      // RESULT belongs to the SESSION, exactly like the gate: it applies whenever the viewer is
      // back on that session; applying to a different session is what the sessionId fence
      // prevents — in that case the session's cached detail is invalidated instead.
      setState({ compactingSession: sessionId });

      try {
        const result = await requestJson<CompactResponse>(
          adapters,
          `/sessions/${encodeURIComponent(sessionId)}/compact`,
          { method: "POST" }
        );

        if (state.sessionId !== sessionId) {
          invalidateSession(sessionId);

          return;
        }

        if (result.compacted && result.messages && result.context) {
          setState({
            messages: result.messages,
            usage: {
              used: result.context.tokens,
              max: result.context.window,
              source: result.context.source
            }
          });
        } else {
          adapters.notify?.({ code: "compact_noop" });
        }
      } catch (error) {
        if (!adapters.onUnauthorized?.(error) && state.sessionId === sessionId) {
          adapters.notify?.({ code: "compact_failed", error });
        }
      } finally {
        // Session-keyed release: only this request's own settlement frees the gate (single-
        // flight makes the equality exact) — regardless of which view is open by now, because
        // the server lease it mirrors is released exactly here too.
        if (state.compactingSession === sessionId) {
          setState({ compactingSession: null });
        }
      }
    },

    fetchStatus: () => requestJson<AssistantStatus>(adapters, "/status", { method: "GET" }),

    fetchSessions: async () => {
      const body = await requestJson<{ sessions: SessionSummary[] }>(adapters, "/sessions", {
        method: "GET"
      });

      return body.sessions;
    },

    fetchConfig: () => requestJson<ConfigResponse>(adapters, "/config", { method: "GET" }),

    setActiveProvider: provider => requestJson<ConfigResponse>(adapters, "/config/state", {
      method: "PUT",
      body: { active: provider }
    }),

    deleteSession: async id => {
      await requestJson<void>(adapters, `/sessions/${encodeURIComponent(id)}`, { method: "DELETE" });
      invalidateSessions();

      if (state.sessionId === id) {
        openGeneration += 1;
        setState({
          sessionId: null,
          messages: [],
          usage: null,
          compacting: false,
          loadingSession: false,
          pendingInteraction: null
        });
      }
    }
  };
}
