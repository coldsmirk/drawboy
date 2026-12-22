// The user's stored conversations.

import type { SessionList } from "../protocol";
import type { Navigation } from "./navigation";
import type { Notices } from "./notices";
import type { Requests } from "./requests";
import type { SessionCache } from "./session-cache";
import type { Store } from "./store";

import { sessionPath } from "./requests";

export interface Sessions {
  /**
   * One page of them, most recently active first. Rejects on failure.
   */
  list: (cursor?: string, limit?: number) => Promise<SessionList>;
  /**
   * Delete one; resolves whether it was deleted.
   */
  remove: (id: string) => Promise<boolean>;
}

export interface SessionParts {
  store: Store;
  requests: Requests;
  notices: Notices;
  cache: SessionCache;
  navigation: Navigation;
}

export function createSessions({
  store,
  requests,
  notices,
  cache,
  navigation
}: SessionParts): Sessions {
  return {
    list: async (cursor, limit) => {
      const query = new URLSearchParams();

      if (cursor !== undefined) {
        query.set("cursor", cursor);
      }

      if (limit !== undefined) {
        query.set("limit", String(limit));
      }

      const suffix = query.size > 0 ? `?${query.toString()}` : "";

      return await requests.call<SessionList>(`/sessions${suffix}`, { method: "GET" });
    },

    remove: async id => {
      try {
        await requests.call<undefined>(sessionPath(id), { method: "DELETE" });
      } catch (error) {
        notices.fail("delete_failed", error);

        return false;
      }

      cache.invalidate(id);

      if (store.getState().sessionId === id) {
        navigation.begin();
      }

      return true;
    }
  };
}
