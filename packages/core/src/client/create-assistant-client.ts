// The assistant client, put together from its parts.

import type { AssistantClient, AssistantClientAdapters, AssistantClientOptions } from "../client";

import { createCards } from "./cards";
import { createTellChanged } from "./changes";
import { createCompaction } from "./compaction";
import { createDrafts } from "./draft";
import { createErrors } from "./errors";
import { createFrameLog } from "./frame-log";
import { createFrameObserver } from "./frames";
import { createNavigation } from "./navigation";
import { createQueue } from "./queue";
import { createSessionRecord } from "./record";
import { createRequests } from "./requests";
import { createSending } from "./send";
import { createSessions } from "./sessions";
import { createStatus } from "./status";
import { CANCEL_GRACE_MS, createStop } from "./stop";
import { createStore } from "./store";
import { createStreamReader } from "./stream";
import { createToolResults } from "./tool-results";
import { createTurns } from "./turn";
import { createView } from "./view";
import { createWatch } from "./watch";

/**
 * The pause before a broken or watched turn is first read back.
 */
const RECONCILE_PAUSE_MS = 800;

// What the other parts stand on: the state, the view, and the ways to the server and the host.
function createFoundation(adapters: AssistantClientAdapters) {
  const store = createStore();
  const errors = createErrors(adapters, store);
  const requests = createRequests(adapters, errors);

  return {
    store,
    view: createView(),
    errors,
    requests,
    status: createStatus(store, requests),
    drafts: createDrafts(store),
    queue: createQueue(store),
    toolResults: createToolResults(adapters),
    tellChanged: createTellChanged(adapters)
  };
}

type Foundation = ReturnType<typeof createFoundation>;

// What a turn goes through: streamed, answered, stopped, read back, watched.
function createTurnPath(
  adapters: AssistantClientAdapters,
  foundation: Foundation,
  { reconcilePauseMs: pause = RECONCILE_PAUSE_MS, cancelGraceMs: grace = CANCEL_GRACE_MS }: AssistantClientOptions
) {
  const frameLog = createFrameLog();
  const record = createSessionRecord(foundation);
  const watch = createWatch({
    ...foundation,
    record,
    pause
  });
  const stop = createStop({ ...foundation, grace });
  const cards = createCards({ ...foundation, pause });
  const observe = createFrameObserver({
    ...foundation,
    cards,
    stop
  });
  const readStream = createStreamReader({
    ...foundation,
    adapters,
    observe,
    frameLog
  });
  const turns = createTurns({
    ...foundation,
    record,
    cards,
    stop,
    watch,
    readStream,
    pause
  });

  return {
    frameLog,
    record,
    watch,
    stop,
    cards,
    turns
  };
}

export function createAssistantClient(
  adapters: AssistantClientAdapters,
  options: AssistantClientOptions = {}
): AssistantClient {
  const foundation = createFoundation(adapters);
  const {
    store,
    errors,
    requests,
    status,
    drafts,
    queue
  } = foundation;
  const path = createTurnPath(adapters, foundation, options);
  const sending = createSending({ ...foundation, ...path });
  const navigation = createNavigation({
    ...foundation,
    ...path,
    drain: sending.drain
  });
  const sessions = createSessions({ ...foundation, navigation });
  const compaction = createCompaction({ ...foundation, ...path });

  return {
    getState: store.getState,
    subscribe: store.subscribe,
    send: sending.send,
    submitDraft: sending.submitDraft,
    askAgain: sending.askAgain,
    setDraft: drafts.set,
    dequeue: queue.remove,
    cancel: path.stop.cancel,
    selectModel: status.choose,
    newSession: navigation.begin,
    openSession: navigation.open,
    answerInteraction: path.cards.answer,
    compactSession: compaction.run,
    deleteSession: sessions.remove,
    refreshStatus: status.read,
    fetchSessions: sessions.list,
    clearError: errors.clear,
    subscribeFrames: path.frameLog.subscribe,
    readSession: requests.readSession
  };
}
