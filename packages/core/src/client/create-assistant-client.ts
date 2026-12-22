// The assistant client, put together from its parts.

import type { AssistantClient, AssistantClientAdapters, AssistantClientOptions } from "../client";

import { createCards } from "./cards";
import { createCompaction } from "./compaction";
import { createDraft } from "./draft";
import { createFrameLog } from "./frame-log";
import { createFrameObserver } from "./frames";
import { createNavigation } from "./navigation";
import { createNotices } from "./notices";
import { createQueue } from "./queue";
import { createSessionRecord } from "./record";
import { createRequests } from "./requests";
import { createSending } from "./send";
import { createSessionCache } from "./session-cache";
import { createSessions } from "./sessions";
import { createStatus } from "./status";
import { CANCEL_GRACE_MS, createStop } from "./stop";
import { createStore } from "./store";
import { createStreamReader } from "./stream";
import { createToolResults } from "./tool-results";
import { createTurns } from "./turn";
import { createView } from "./view";
import { createWatch } from "./watch";

// What the other parts stand on: the state, the view, and the ways to the server and the host.
function createFoundation(adapters: AssistantClientAdapters) {
  const store = createStore();
  const notices = createNotices(adapters, store);
  const requests = createRequests(adapters, notices);

  return {
    store,
    view: createView(),
    notices,
    requests,
    cache: createSessionCache(adapters, requests),
    status: createStatus(store, requests),
    draft: createDraft(store),
    toolResults: createToolResults(adapters)
  };
}

type Foundation = ReturnType<typeof createFoundation>;

// What a turn goes through: streamed, answered, stopped, read back, watched.
function createTurnPath(
  adapters: AssistantClientAdapters,
  {
    store,
    view,
    notices,
    requests,
    cache,
    status,
    draft,
    toolResults
  }: Foundation,
  { pause, grace }: { pause: number; grace: number }
) {
  const frameLog = createFrameLog();
  const record = createSessionRecord({
    store,
    view,
    requests,
    toolResults,
    pause
  });
  const watch = createWatch({
    store,
    view,
    requests,
    record,
    pause
  });
  const stop = createStop({
    store,
    view,
    requests,
    notices,
    watch,
    draft,
    grace
  });
  const cards = createCards({
    store,
    view,
    requests,
    notices,
    pause
  });
  const observe = createFrameObserver({
    adapters,
    store,
    view,
    cards,
    stop
  });
  const readStream = createStreamReader({
    store,
    view,
    observe,
    frameLog,
    toolResults
  });
  const turns = createTurns({
    store,
    view,
    requests,
    notices,
    draft,
    status,
    cache,
    record,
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
    view,
    notices,
    requests,
    cache,
    status,
    draft,
    toolResults
  } = foundation;
  const {
    frameLog,
    record,
    watch,
    stop,
    cards,
    turns
  } = createTurnPath(adapters, foundation, {
    pause: options.reconcilePauseMs ?? 800,
    grace: options.cancelGraceMs ?? CANCEL_GRACE_MS
  });
  const queue = createQueue(store, turns);
  const sending = createSending({
    store,
    turns,
    queue,
    cards,
    draft
  });
  const navigation = createNavigation({
    store,
    view,
    cache,
    notices,
    queue,
    watch,
    toolResults
  });
  const sessions = createSessions({
    store,
    requests,
    notices,
    cache,
    navigation
  });
  const compaction = createCompaction({
    store,
    view,
    requests,
    notices,
    cache,
    record,
    status
  });

  return {
    getState: store.getState,
    subscribe: store.subscribe,
    send: sending.send,
    askAgain: sending.askAgain,
    fillDraft: draft.fill,
    dequeue: queue.remove,
    cancel: stop.cancel,
    takeHandedBack: draft.take,
    selectModel: status.choose,
    newSession: navigation.begin,
    openSession: navigation.open,
    answerInteraction: async answer => {
      await cards.answer(answer);
    },
    compactSession: compaction.run,
    deleteSession: sessions.remove,
    refreshStatus: status.read,
    fetchSessions: sessions.list,
    dismissNotice: notices.dismiss,
    subscribeFrames: frameLog.subscribe,
    readSession: requests.readSession
  };
}
