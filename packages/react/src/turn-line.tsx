// Why a reply stopped short, as a quiet line of the transcript: a notice, or a failure — which,
// while it is the latest word of the conversation, can be asked again from its line.

import type { AssistantPart, NoticeCode } from "@coldsmirk/drawboy-core";

import { Button } from "@mantine/core";
import clsx from "clsx";

import { useAssistant, useAssistantLocale, useAssistantSelector, useTurnContext } from "./context";
import { IconAlert, IconRefresh } from "./icons";

/**
 * A reply that stopped short through no word of the user's or the model's, and changed nothing
 * unseen: asking again is all there is to do about it.
 */
const FAILURES: ReadonlySet<string> = new Set<NoticeCode>(["audit_unavailable", "client_gone", "internal", "shutdown"]);

/**
 * A failure whose turn is recorded still, in the background: asking again would double it.
 */
const COMMIT_PENDING = "commit_pending";

type TurnLinePart = Extract<AssistantPart, { type: "error" | "notice" }>;

function useTurnWords(part: TurnLinePart): string {
  const locale = useAssistantLocale();

  if (part.type === "notice") {
    return (locale.notices as Partial<Record<string, string>>)[part.code] ?? locale.unknownNotice(part.code);
  }

  // A provider failure speaks the UI's language by its class; any other failure (a commit that
  // could not land) keeps the server's own message, in the host's language.
  const cause = (locale.failureClasses as Partial<Record<string, string>>)[part.code];

  return cause === undefined ? part.message : locale.turnFailed(cause);
}

function AskAgain({ part }: { part: TurnLinePart }) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const readContext = useTurnContext();
  // The latest word of an idle conversation, with an assistant to ask.
  const offered = useAssistantSelector(state => {
    const last = state.messages.at(-1);

    return state.status === "idle" && state.assistant?.enabled !== false && last?.role === "assistant" && last.parts.at(-1) === part;
  });

  return offered
    ? (
        <Button
          className="drawboy-ask-again"
          leftSection={<IconRefresh size={14} />}
          size="compact-sm"
          variant="subtle"
          onClick={() => {
            void client.askAgain(readContext());
          }}
        >
          {locale.askAgain}
        </Button>
      )
    : null;
}

export function TurnLine({ part }: { part: TurnLinePart }) {
  const words = useTurnWords(part);
  const failed = part.type === "error" || FAILURES.has(part.code);

  // A record in the transcript, not an alarm: `role="alert"` would re-announce it whenever the
  // message remounts (the live tail announces it once, as it arrives).
  return (
    <div className={clsx("drawboy-turn-line", failed && "drawboy-edged")} data-code={part.code} role="note">
      {failed ? <IconAlert className="drawboy-shrink0 drawboy-tone-waiting" size={16} /> : null}
      <span className="drawboy-turn-words">{words}</span>
      {failed && part.code !== COMMIT_PENDING ? <AskAgain part={part} /> : null}
    </div>
  );
}
