// A send's turn, from its message to its end.
//
// A view's turn runs through explicit states — idle → sending (the request is in flight) →
// streaming (the server started the turn) → idle — and its stream ends in exactly one of three
// ways: the server's `finish` frame (the frames already carried everything to show), a refusal
// before the turn existed (the message goes back to the draft), or a broken stream. A broken stream
// never guesses: the client reads the conversation back and shows what the server recorded,
// attributing the send by the ids it minted (never by text). While a turn of it runs on there
// without this view's stream, the view is `observing`.
//
// The user's words are in one place at every moment, the one the send's outcome names: only the
// record says that a send landed, and one that did not goes back to the draft — from a view that
// was left as well.

import type { SendOptions, SendOutcome } from "../client";
import type { ChatRequest, SessionDetail } from "../protocol";
import type { TurnReduction } from "../reducer";
import type { Cards } from "./cards";
import type { TellChanged } from "./changes";
import type { Drafts } from "./draft";
import type { Errors } from "./errors";
import type { SessionRecord, Standing } from "./record";
import type { Requests } from "./requests";
import type { Status } from "./status";
import type { Stop } from "./stop";
import type { Store } from "./store";
import type { ReadStream } from "./stream";
import type { RunningTurn, View } from "./view";
import type { Watch } from "./watch";

import { nanoid } from "nanoid";

import { appendNotice, settleInterrupted, startTurn, userMessage } from "../reducer";
import { isDrawboys, request, TransportError } from "../transport";
import { createPace } from "./pace";
import { draftOf } from "./queue";
import { modelUnavailable } from "./status";
import { READ_ATTEMPTS } from "./watch";

/**
 * Whether a message landed.
 */
export type Landing = Extract<SendOutcome, "failed" | "sent">;

export interface Turns {
  /**
   * Run one message's turn in the view; resolves once the view has done with it. `landed` hears, once,
   * whether the message landed, as soon as that is known.
   */
  run: (text: string, options: SendOptions, landed: (landing: Landing) => void) => Promise<void>;
}

export interface TurnParts {
  store: Store;
  view: View;
  requests: Requests;
  errors: Errors;
  drafts: Drafts;
  status: Status;
  record: SessionRecord;
  cards: Cards;
  stop: Stop;
  watch: Watch;
  readStream: ReadStream;
  tellChanged: TellChanged;
  pause: number;
}

/**
 * One message on its way, as the view sent it.
 */
interface Send {
  turn: RunningTurn;
  /**
   * The conversation was minted for this send.
   */
  isNew: boolean;
  text: string;
  options: SendOptions;
  /**
   * The turn as streamed so far.
   */
  reduction: TurnReduction;
  /**
   * What kept the send from an answer, or refused it.
   */
  cause?: unknown;
  /**
   * Whether the conversation's record has said that it holds the message, or does not.
   */
  judged: boolean;
  /**
   * What became of it, once that is known.
   */
  landing: Landing | null;
  settle: (landing: Landing) => void;
}

/**
 * How a turn's request ended: with the server's `finish`, with a refusal before the turn existed, or
 * with neither.
 */
type StreamEnd = "finished" | "refused" | "broken";

function openSend({ store }: TurnParts, text: string, options: SendOptions, landed: (landing: Landing) => void): Send {
  const { sessionId, messages } = store.getState();

  const send: Send = {
    turn: {
      controller: new AbortController(),
      // A new conversation's id is minted here, so a send whose response is lost stays
      // reconcilable by reading the session.
      sessionId: sessionId ?? nanoid(),
      messageId: nanoid(),
      started: false,
      stop: "none",
      landed: () => {
        send.settle("sent");
      }
    },
    isNew: sessionId === null,
    text,
    options,
    reduction: startTurn(messages, userMessage(text, options.attachments ?? [])),
    judged: false,
    landing: null,
    settle: landing => {
      if (send.landing !== null) {
        return;
      }

      send.landing = landing;
      landed(landing);
    }
  };

  return send;
}

function chatRequest({
  turn,
  text,
  options
}: Send): ChatRequest {
  const attachments = options.attachments ?? [];

  return {
    session_id: turn.sessionId,
    message_id: turn.messageId,
    message: text,
    ...(attachments.length > 0) && { attachments },
    ...options.context !== undefined && { context: options.context },
    ...options.model !== undefined && { model: options.model }
  };
}

// The send never landed: its words go back to the user, who is told why unless they stopped it.
function giveBack({ drafts, errors }: TurnParts, send: Send): void {
  drafts.giveBack([draftOf(send)]);
  send.settle("failed");

  if (send.turn.stop === "none") {
    errors.fail("send_never_landed", send.cause);
  }
}

// The turn does not exist, nor does anything of it: the view stands as it did before the send.
function rollBack({ store }: TurnParts, send: Send): void {
  const { messages, userIndex } = send.reduction;

  store.setState({
    status: "idle",
    cancelling: false,
    messages: messages.slice(0, userIndex),
    sessionId: send.isNew ? null : send.turn.sessionId
  });
}

// The server refused the send before its turn existed.
function takeRefusal(parts: TurnParts, send: Send): void {
  const {
    store,
    drafts,
    errors,
    status
  } = parts;
  const { cause, turn } = send;

  store.batch(() => {
    rollBack(parts, send);
    drafts.giveBack([draftOf(send)]);
  });
  send.settle("failed");

  if (turn.stop === "none") {
    errors.fail(modelUnavailable(cause) ? "model_unavailable" : "send_rejected", cause);
  }

  if (modelUnavailable(cause)) {
    // The model was withdrawn since the status was read: read what is on offer now.
    void status.read();
  }
}

function blame(send: Send, cause: unknown): void {
  send.cause ??= cause;
}

// The request, and what its answer comes to.
async function exchange({ requests, readStream }: TurnParts, send: Send): Promise<StreamEnd> {
  try {
    const response = await requests.transport("/chat", {
      method: "POST",
      body: chatRequest(send),
      signal: send.turn.controller.signal
    });

    requests.checkProtocol(response);

    if (response.ok) {
      const finished = await readStream(response, send.reduction, next => {
        send.reduction = next;
      });

      return finished ? "finished" : "broken";
    }

    const refusal: unknown = await request<never>(response).catch((error: unknown) => error);

    blame(send, refusal);
    requests.unauthorized(refusal);

    // A client error, or drawboy's own refusal (a 500 included: drawboy answers before the turn
    // records anything): the turn was never started. A gateway's 5xx says nothing about the server
    // behind it.
    return response.status < 500 || isDrawboys(response) ? "refused" : "broken";
  } catch (error) {
    blame(send, error);

    return "broken";
  }
}

// Take the record's word for whether the message landed.
function take(parts: TurnParts, send: Send, standing: Standing): void {
  if (standing === "held") {
    return;
  }

  send.judged = true;

  if (standing === "recorded") {
    send.settle("sent");
  } else {
    giveBack(parts, send);
  }
}

// What a read of the conversation says of the send.
async function judge(parts: TurnParts, send: Send, detail: SessionDetail): Promise<void> {
  const { record, stop } = parts;
  const { turn } = send;

  if (detail.turn_active && detail.turn_message_id === turn.messageId) {
    // The stop's wait ran out and dropped a request the server had in fact taken: ask it now, so the
    // turn stops as cancelled rather than when it notices the dropped stream.
    await stop.deliver(turn);
  }

  if (!send.judged) {
    take(parts, send, await record.standing(detail, turn.messageId));
  }
}

// The stream broke, or never came: the view shows what the server has.
async function recover(parts: TurnParts, send: Send): Promise<void> {
  const {
    store,
    view,
    watch
  } = parts;
  const { sessionId, messageId } = send.turn;

  view.observe(messageId);

  const end = await watch.run(sessionId, async detail => {
    await judge(parts, send, detail);
  });

  if (end === "gone" && send.landing === null) {
    store.batch(() => {
      rollBack(parts, send);
      giveBack(parts, send);
    });
  } else if (end === "gone") {
    store.setState({
      status: "idle",
      cancelling: false,
      messages: settleInterrupted(send.reduction).messages
    });
  } else if (end === "unreachable") {
    // The words stay in the conversation, under the notice that nobody knows what became of them.
    send.settle("sent");
    store.setState({
      status: "idle",
      cancelling: false,
      messages: appendNotice(settleInterrupted(send.reduction), "outcome_unknown").messages
    });
  }
}

// The view was left before the server said what became of the send: found out behind the next one,
// for the words' sake.
async function trace({
  requests,
  record,
  drafts,
  pause
}: TurnParts, send: Send): Promise<void> {
  const { sessionId, messageId } = send.turn;
  const pace = createPace(pause);

  for (let misses = 0; misses < READ_ATTEMPTS;) {
    await pace.wait();

    try {
      const standing = await record.standing(await requests.readSession(sessionId), messageId);

      if (standing === "recorded") {
        send.settle("sent");

        return;
      }

      if (standing === "absent") {
        break;
      }
    } catch (error) {
      if (error instanceof TransportError && error.status === 404) {
        break;
      }

      misses += 1;
    }
  }

  drafts.giveBack([draftOf(send)]);
  send.settle("failed");
}

// The turn, from its request until the view has done with it.
async function carry(parts: TurnParts, send: Send): Promise<void> {
  const {
    store,
    view,
    cards,
    drafts,
    tellChanged
  } = parts;
  const { turn } = send;
  const { signal } = view;
  const end = await exchange(parts, send);

  clearTimeout(turn.grace);

  if (signal.aborted) {
    if (end === "refused") {
      drafts.giveBack([draftOf(send)]);
      send.settle("failed");
    } else if (send.landing === null) {
      await trace(parts, send);
    }
  } else {
    view.running = null;
    store.batch(() => {
      store.setState({ compacting: false, retry: null });
      cards.clear();

      if (end === "finished") {
        store.setState({ status: "idle", cancelling: false });
        send.settle("sent");
      }
    });

    if (end === "refused") {
      takeRefusal(parts, send);
    } else if (end === "broken") {
      await recover(parts, send);

      return;
    }
  }

  if (end !== "refused" && send.landing === "sent") {
    tellChanged(turn.sessionId);
  }
}

export function createTurns(parts: TurnParts): Turns {
  const {
    store,
    view,
    errors
  } = parts;

  return {
    run: async (text, options, landed) => {
      const send = openSend(parts, text, options, landed);

      view.running = send.turn;
      store.batch(() => {
        errors.clear();
        store.setState({
          status: "sending",
          sessionId: send.turn.sessionId,
          messages: send.reduction.messages,
          retry: null,
          cancelling: false
        });
      });

      await carry(parts, send);
    }
  };
}
