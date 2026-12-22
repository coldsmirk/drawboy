// Why a reply stopped short, as a quiet line of the transcript: a notice, or a failure — which,
// while it is the latest word of the conversation, can be asked again from its line.

import type { AssistantClientState, AssistantPart, NoticeCode } from "@coldsmirk/drawboy-core";

import { Button } from "@mantine/core";
import clsx from "clsx";

import { useFocusHandedBack } from "../composer-focus";
import { useAssistant, useAssistantLocale, useAssistantSelector, useTurnContext } from "../context";
import { IconAlert, IconRefresh } from "../icons";

/**
 * A reply that stopped short through no word of the user's or the model's.
 */
const FAILURES: ReadonlySet<string> = new Set<NoticeCode>(["audit_unavailable", "client_gone", "internal", "shutdown"]);

/**
 * A failure whose turn is recorded still, in the background: asking again would double it.
 */
const COMMIT_PENDING = "commit_pending";

/**
 * Whether the conversation's latest question can be asked again from `part`, its latest word: the
 * view is idle, with an assistant to ask, and every call the turn made is known to have ended —
 * where one is not, asking twice may do twice.
 */
function canAskAgain(state: AssistantClientState, part: TurnLinePart): boolean {
  const { messages } = state;
  const last = messages.at(-1);

  return state.status === "idle"
    && state.assistant?.enabled !== false
    && last?.role === "assistant"
    && last.parts.at(-1) === part
    && messages
      .slice(messages.findLastIndex(message => message.role === "user") + 1)
      .every(message => message.role !== "assistant" || message.parts.every(each => each.type !== "tool" || each.state !== "output_unknown"));
}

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

function AskAgain() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const readContext = useTurnContext();
  const handedBack = useFocusHandedBack();

  return (
    <Button
      {...handedBack}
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
  );
}

export function TurnLine({ part }: { part: TurnLinePart }) {
  const words = useTurnWords(part);
  const failed = part.type === "error" || FAILURES.has(part.code);
  const canAsk = useAssistantSelector(state => canAskAgain(state, part));

  // A record in the transcript, not an alarm: `role="alert"` would re-announce it whenever the
  // message remounts (the live tail announces it once, as it arrives).
  return (
    <div className={clsx("drawboy-turn-line", failed && "drawboy-edged")} data-code={part.code} role="note">
      {failed ? <IconAlert className="drawboy-shrink0 drawboy-tone-waiting" size={16} /> : null}
      <span className="drawboy-turn-words">{words}</span>
      {failed && canAsk && part.code !== COMMIT_PENDING ? <AskAgain /> : null}
    </div>
  );
}
