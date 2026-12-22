// The user's stored conversations.

import type { AssistantClient } from "../client";
import type { SessionList } from "../protocol";
import type { TellChanged } from "./changes";
import type { Errors } from "./errors";
import type { Navigation } from "./navigation";
import type { Requests } from "./requests";
import type { Store } from "./store";

import { TransportError } from "../transport";
import { sessionPath } from "./requests";

export interface Sessions {
  list: AssistantClient["fetchSessions"];
  remove: AssistantClient["deleteSession"];
}

export interface SessionParts {
  store: Store;
  requests: Requests;
  errors: Errors;
  navigation: Navigation;
  tellChanged: TellChanged;
}

function hasStatus(error: unknown, status: number): boolean {
  return error instanceof TransportError && error.status === status;
}

export function createSessions({
  store,
  requests,
  errors,
  navigation,
  tellChanged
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
        if (!hasStatus(error, 404)) {
          errors.fail("delete_failed", error);

          return hasStatus(error, 409) ? "busy" : "failed";
        }
      }

      tellChanged(id);

      if (store.getState().sessionId === id) {
        navigation.begin();
      }

      return "deleted";
    }
  };
}
