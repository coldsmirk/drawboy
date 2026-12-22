// Why a reply stopped short, as a quiet line of the transcript: a notice, or a failure — which,
// while it is the latest word of the conversation, can be asked again from its line.

import type { AssistantClientState, AssistantPart, NoticeCode, TurnErrorCode } from "@coldsmirk/drawboy-core";

import { repeatableQuestion } from "@coldsmirk/drawboy-core";
import { Button } from "@mantine/core";
import clsx from "clsx";

import { useFocusHandedBack } from "../composer-focus";
import { useAssistant, useAssistantLocale, useAssistantSelector, useTurnOptions } from "../context";
import { IconAlert, IconRefresh } from "../icons";
import { turnEndWords } from "../words";

/**
 * A reply that stopped short through no word of the user's or the model's.
 */
const FAILURES: ReadonlySet<string> = new Set<NoticeCode>(["audit_unavailable", "client_gone", "internal", "shutdown"]);

/**
 * A failure whose turn is recorded still, in the background: asking again would double it.
 */
const COMMIT_PENDING: TurnErrorCode = "commit_pending";

/**
 * Whether the conversation's latest question can be asked again from `part`, its latest word: the
 * client would send it, there is an assistant to ask, and every call the turn made is known to have
 * ended — where one is not, asking twice may do twice.
 */
function canAskAgain(state: AssistantClientState, part: TurnLinePart): boolean {
  const { messages } = state;
  const last = messages.at(-1);

  return state.assistant?.enabled !== false
    && last?.role === "assistant"
    && last.parts.at(-1) === part
    && messages
      .slice(messages.findLastIndex(message => message.role === "user") + 1)
      .every(message => message.role !== "assistant" || message.parts.every(each => each.type !== "tool" || each.state !== "output_unknown"))
      && repeatableQuestion(state) !== null;
}

type TurnLinePart = Extract<AssistantPart, { type: "error" | "notice" }>;

function AskAgain() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const turnOptions = useTurnOptions();
  const handedBack = useFocusHandedBack();

  return (
    <Button
      {...handedBack}
      className="drawboy-ask-again"
      leftSection={<IconRefresh size={14} />}
      size="compact-sm"
      variant="subtle"
      onClick={() => {
        void client.askAgain(turnOptions());
      }}
    >
      {locale.askAgain}
    </Button>
  );
}

export function TurnLine({ part }: { part: TurnLinePart }) {
  const locale = useAssistantLocale();
  const failed = part.type === "error" || FAILURES.has(part.code);
  const canAsk = useAssistantSelector(state => canAskAgain(state, part));

  // A record in the transcript, not an alarm: `role="alert"` would re-announce it whenever the
  // message remounts (the live tail announces it once, as it arrives).
  return (
    <div className={clsx("drawboy-turn-line", failed && "drawboy-edged")} data-code={part.code} role="note">
      {failed ? <IconAlert className="drawboy-tone-waiting" size={16} /> : null}
      <span className="drawboy-turn-words">{turnEndWords(part, locale)}</span>
      {failed && canAsk && part.code !== COMMIT_PENDING ? <AskAgain /> : null}
    </div>
  );
}
