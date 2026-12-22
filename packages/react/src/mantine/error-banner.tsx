// The client's latest error as a line that can be dismissed — a refused send, a failed load, an
// answer that did not go through — and beneath it what the server said, where it said more. The
// formed panel shows it, unless the host tells of errors itself (the client's `onError`).

import { CloseButton } from "@mantine/core";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "../context";
import { IconAlert } from "../icons";
import { errorWords } from "../words";

export function ErrorBanner() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const error = useAssistantSelector(state => state.error);

  if (error === null) {
    return null;
  }

  const { text, detail } = errorWords(error, locale);

  return (
    <div className="drawboy-error drawboy-edged" data-code={error.code} role="status">
      <IconAlert className="drawboy-shrink0 drawboy-tone-waiting" size={16} />

      <span className="drawboy-turn-words">
        {text}
        {detail === null ? null : <span className="drawboy-call-aside">{detail}</span>}
      </span>

      <CloseButton aria-label={locale.dismiss} size="sm" onClick={() => client.clearError()} />
    </div>
  );
}
