// A send's turn, from its message to its end.
//
// A view's turn runs through explicit states — idle → sending (the request is in flight) →
// streaming (the server started the turn) → idle — and ends in exactly one of three ways: the
// server's `finish` frame (the frames already carried everything to show), a refusal before the
// turn existed (the optimistic message rolls back), or a broken stream. A broken stream never
// guesses: the client reads the session back from the server — bypassing any cache — and shows
// what the server recorded, attributing the send by the ids it minted (never by text). A turn
// the server still runs without this view's stream (the stream broke, or the session was opened
// mid-turn) is `observing`: the client polls until it ends, then shows its record.

import type { SendOptions, SendResolution } from "../client";
import type { ChatRequest } from "../protocol";
import type { TurnReduction } from "../reducer";
import type { Draft } from "./draft";
import type { Notices } from "./notices";
import type { SessionRecord, Verdict } from "./record";
import type { Requests } from "./requests";
import type { SessionCache } from "./session-cache";
import type { Status } from "./status";
import type { Store } from "./store";
import type { ReadStream } from "./stream";
import type { RunningTurn, View } from "./view";
import type { Watch } from "./watch";

import { nanoid } from "nanoid";

import { PROTOCOL_HEADER } from "../protocol";
import { startTurn, userMessage } from "../reducer";
import { request } from "../transport";
import { sleep } from "./sleep";
import { modelUnavailable } from "./status";
import { requestCancel } from "./stop";

export interface Turns {
  /**
   * Run one message's turn in the view, to its end.
   */
  run: (text: string, options: SendOptions) => Promise<SendResolution>;
}

export interface TurnParts {
  store: Store;
  view: View;
  requests: Requests;
  notices: Notices;
  draft: Draft;
  status: Status;
  cache: SessionCache;
  record: SessionRecord;
  watch: Watch;
  readStream: ReadStream;
  pause: number;
}

/**
 * One message on its way, as the view sent it.
 */
interface Send {
  turn: RunningTurn;
  /**
   * The conversation the message named: `turn.sessionId` takes the server's word once the turn
   * starts.
   */
  sessionId: string;
  /**
   * The conversation was minted for this send.
   */
  isNew: boolean;
  generation: number;
  text: string;
  options: SendOptions;
  reduction: TurnReduction;
}

function openSend({ store, view }: TurnParts, text: string, options: SendOptions): Send {
  const { generation } = view;
  const { sessionId: current, messages } = store.getState();
  const messageId = nanoid();
  // A new conversation's id is minted here, so a send whose response is lost stays
  // reconcilable by reading the session.
  const sessionId = current ?? nanoid();
  const reduction = startTurn(messages, userMessage(text, options.attachments ?? []));
  const turn: RunningTurn = {
    controller: new AbortController(),
    sessionId,
    messageId,
    started: false,
    cancelled: false
  };

  return {
    turn,
    sessionId,
    isNew: current === null,
    generation,
    text,
    options,
    reduction
  };
}

// The send provably never landed: its message leaves the view and goes back to the user.
function rollBack({ store, draft }: TurnParts, send: Send): void {
  store.setState({
    messages: send.reduction.messages.slice(0, send.reduction.userIndex),
    sessionId: send.isNew ? null : send.sessionId
  });
  draft.handBack([
    {
      id: send.turn.messageId,
      text: send.text,
      options: send.options
    }
  ]);
}

// No answer said whether the send landed (a network failure, a gateway's error, a cancel
// before the server started the turn): only the server's record can.
async function settleUnanswered(parts: TurnParts, send: Send, error: unknown): Promise<Verdict> {
  const {
    view,
    requests,
    notices,
    record,
    pause
  } = parts;
  const {
    turn,
    sessionId,
    generation
  } = send;

  await sleep(pause);

  if (generation !== view.generation) {
    return "settled";
  }

  const landed = await record.landed(sessionId, turn.messageId);

  if (generation !== view.generation) {
    return "settled";
  }

  if (landed === false) {
    rollBack(parts, send);

    if (!turn.cancelled) {
      notices.fail("send_never_landed", error);
    }

    return "rolled_back";
  }

  if (turn.cancelled) {
    // The stop's wait ran out and dropped a request the server had in fact started: deliver
    // it now, so the turn stops as cancelled rather than when it notices the dropped stream.
    await requestCancel(requests, sessionId, turn.messageId).catch(() => undefined);
  }

  return await record.reconcile(sessionId, turn.messageId, send.reduction, generation);
}

function chatRequest({
  sessionId,
  turn,
  text,
  options
}: Send): ChatRequest {
  const attachments = options.attachments ?? [];

  return {
    session_id: sessionId,
    message_id: turn.messageId,
    message: text,
    ...(attachments.length > 0) && { attachments },
    ...options.context !== undefined && { context: options.context },
    ...options.model !== undefined && { model: options.model }
  };
}

// The request, and what its answer comes to.
async function exchange(parts: TurnParts, send: Send): Promise<Verdict> {
  const {
    view,
    requests,
    notices,
    status,
    record,
    readStream
  } = parts;
  const {
    turn,
    generation,
    reduction
  } = send;
  const body = chatRequest(send);
  let response: Response;

  try {
    response = await requests.transport("/chat", {
      method: "POST",
      body,
      signal: turn.controller.signal
    });
  } catch (error) {
    return generation === view.generation ? await settleUnanswered(parts, send, error) : "settled";
  }

  requests.checkProtocol(response);

  if (!response.ok) {
    const refusal: unknown = await request<never>(response).catch((error: unknown) => error);

    requests.unauthorized(refusal);

    // A client error, or drawboy's own refusal (it carries the protocol header — a 500
    // included: drawboy answers before the turn records anything): the turn was never
    // started. A gateway's 5xx says nothing about the server behind it.
    if (response.status >= 500 && !response.headers.has(PROTOCOL_HEADER)) {
      return generation === view.generation ? await settleUnanswered(parts, send, refusal) : "settled";
    }

    if (generation === view.generation) {
      rollBack(parts, send);

      if (!turn.cancelled) {
        notices.fail(modelUnavailable(refusal) ? "model_unavailable" : "send_rejected", refusal);
      }
    }

    if (modelUnavailable(refusal)) {
      // The model was withdrawn since the status was read: read what is on offer now.
      void status.read();
    }

    return "rolled_back";
  }

  // The turn as streamed so far — what a broken stream's notice attaches to.
  let latest = reduction;

  try {
    const finished = await readStream(response, reduction, generation, next => {
      latest = next;
    });

    return finished || generation !== view.generation ? "settled" : await record.reconcile(turn.sessionId, turn.messageId, latest, generation);
  } catch {
    return generation === view.generation ? await record.reconcile(turn.sessionId, turn.messageId, latest, generation) : "settled";
  }
}

export function createTurns(parts: TurnParts): Turns {
  const {
    store,
    view,
    cache,
    watch
  } = parts;

  return {
    run: async (text, options) => {
      const send = openSend(parts, text, options);
      const { turn, generation } = send;

      view.running = turn;
      store.setState({
        status: "sending",
        sessionId: send.sessionId,
        messages: send.reduction.messages,
        retry: null,
        cancelling: false,
        notice: null
      });

      let verdict: Verdict = "settled";

      try {
        verdict = await exchange(parts, send);
      } finally {
        clearTimeout(turn.grace);

        if (view.running === turn) {
          view.running = null;
        }

        // A view that moved on manages its own state.
        if (generation === view.generation) {
          store.setState({
            status: verdict === "running" ? "observing" : "idle",
            compacting: false,
            retry: null,
            cancelling: verdict === "running" && store.getState().cancelling,
            pendingInteraction: null,
            answering: false
          });
        }

        cache.invalidate(turn.sessionId);
      }

      if (verdict === "running" && generation === view.generation) {
        await watch.run(turn.sessionId, generation);
      }

      return verdict === "rolled_back" ? "rolled_back" : "completed";
    }
  };
}
