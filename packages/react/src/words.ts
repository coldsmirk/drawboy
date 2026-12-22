// The words of what the client and the protocol say by a code.

import type { AssistantError, AssistantPart } from "@coldsmirk/drawboy-core";

import type { AssistantLocale } from "./locales";

import { TransportError } from "@coldsmirk/drawboy-core";

// A code this version may not know: a newer server's.
type Known = Partial<Record<string, string>>;

/**
 * What a request of the client's met, and beneath it what the server said of it where it said more:
 * drawboy's own refusals in the locale's words, a host's in the host's own.
 */
export function errorWords({ code, cause }: AssistantError, locale: AssistantLocale): { text: string; detail: string | null } {
  const text = locale.errors[code];
  // What answered without the protocol's shape (a gateway) says nothing fit to be read.
  const said = cause instanceof TransportError && cause.code !== null
    ? (locale.serverErrors as Known)[cause.code] ?? cause.message
    : null;

  return { text, detail: said === text ? null : said };
}

/**
 * Why a reply stopped short, as its last part says.
 */
export function turnEndWords(part: Extract<AssistantPart, { type: "error" | "notice" }>, locale: AssistantLocale): string {
  if (part.type === "notice") {
    return (locale.notices as Known)[part.code] ?? locale.unknownNotice(part.code);
  }

  const cause = (locale.failureClasses as Known)[part.code];

  return cause === undefined ? (locale.unsavedTurns as Known)[part.code] ?? part.message : locale.turnFailed(cause);
}
