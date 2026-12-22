// A session's context as the gauge reads it.

import type { ContextUsage, SessionContext } from "../protocol";

export function usageOf(context: SessionContext): ContextUsage | null {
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
