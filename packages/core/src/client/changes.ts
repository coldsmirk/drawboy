// The host told that a stored conversation is no longer what it may have read.

import type { AssistantClientAdapters } from "../client";

import { isolate } from "./isolate";

export type TellChanged = (sessionId: string) => void;

export function createTellChanged({ onSessionChanged }: AssistantClientAdapters): TellChanged {
  return sessionId => {
    if (onSessionChanged) {
      isolate(() => onSessionChanged(sessionId));
    }
  };
}
