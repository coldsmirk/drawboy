// The host's cache of session details, for a host that has one.

import type { AssistantClientAdapters } from "../client";
import type { SessionDetail } from "../protocol";
import type { Requests } from "./requests";

import { isolate } from "./isolate";

export interface SessionCache {
  /**
   * The session as the cache has it, else as the server says.
   */
  read: (id: string) => Promise<SessionDetail>;
  invalidate: (id: string) => void;
}

export function createSessionCache(adapters: AssistantClientAdapters, requests: Requests): SessionCache {
  return {
    read: id => adapters.sessionCache ? adapters.sessionCache.fetchSession(id) : requests.readSession(id),

    invalidate: id => {
      isolate(() => adapters.sessionCache?.invalidateSession(id));
      isolate(() => adapters.sessionCache?.invalidateSessions());
    }
  };
}
