// The client's latest notice as a dismissible line — a refused send, a failed load, an answer
// that did not go through — with what the server said beneath when it said more (in the
// locale's words for the refusals it names by a fixed code). The formed
// panel renders it unless the host surfaces notices itself (the client's `notify`).

import { TransportError } from "@coldsmirk/drawboy-core";
import { CloseButton } from "@mantine/core";
import clsx from "clsx";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "../context";
import { IconAlert } from "../icons";

export function NoticeBanner() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const notice = useAssistantSelector(state => state.notice);

  if (notice === null) {
    return null;
  }

  const text = (locale.clientNotices as Partial<Record<string, string>>)[notice.code] ?? notice.code;
  // What the server said, in the locale's words where the code has fixed ones.
  const said = notice.error instanceof TransportError
    ? locale.serverErrors[notice.error.code] ?? notice.error.message
    : null;
  const detail = said === text ? null : said;

  return (
    <div className="drawboy-notice drawboy-edged" data-code={notice.code} role="status">
      <IconAlert
        className={clsx("drawboy-shrink0", notice.code === "compact_noop" ? "drawboy-tone-muted" : "drawboy-tone-waiting")}
        size={16}
      />

      <span className="drawboy-turn-words">
        {text}
        {detail === null ? null : <span className="drawboy-call-aside">{detail}</span>}
      </span>

      <CloseButton aria-label={locale.dismiss} size="sm" onClick={() => client.dismissNotice()} />
    </div>
  );
}
