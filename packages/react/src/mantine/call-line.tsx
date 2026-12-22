// A call in a line of its own — one that asked the user, once it is answered: the act, what it was
// on, and what came of it, in words. Opened, it shows what it asked.

import type { ToolState } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import type { ToolPartView } from "../context";

import { Collapse, Loader, UnstyledButton } from "@mantine/core";
import clsx from "clsx";
import { useId } from "react";

import { useAssistantLocale, useAssistantUi } from "../context";
import {
  IconChevronDown,
  IconCircleCheck,
  IconCircleMinus,
  IconCircleQuestion,
  IconCircleSlash,
  IconCircleX
} from "../icons";
import { Phrase, ToolSubject, useToolLabel } from "../tool-words";
import { useViewState } from "../view-state";
import { useToolDetail } from "./tool-detail";

type Tone = "failed" | "muted" | "ok" | "waiting";

const UNDER_WAY: { tone: Tone; mark: ReactNode } = { tone: "muted", mark: <Loader color="gray" size={14} /> };

const MARKS: Record<ToolState, { tone: Tone; mark: ReactNode }> = {
  input_streaming: UNDER_WAY,
  input_available: UNDER_WAY,
  approval_requested: UNDER_WAY,
  approval_responded: UNDER_WAY,
  output_available: { tone: "ok", mark: <IconCircleCheck /> },
  output_error: { tone: "failed", mark: <IconCircleX /> },
  output_denied: { tone: "muted", mark: <IconCircleSlash /> },
  output_unknown: { tone: "waiting", mark: <IconCircleQuestion /> },
  interrupted: { tone: "muted", mark: <IconCircleMinus /> }
};

function beneath(said: ReactNode): ReactNode {
  return <span className="drawboy-call-aside">{said}</span>;
}

// What the user should know beneath the line: what went wrong, in the host's words; that an unknown
// end may have changed something.
function Aside({ part }: { part: ToolPartView }) {
  const { tools, locale } = useAssistantUi();

  switch (part.state) {
    case "output_error": {
      return <Phrase part={part} phrase={tools[part.name]?.failure}>{beneath}</Phrase>;
    }

    case "output_unknown": {
      return beneath(locale.unknownOutcome);
    }

    default: {
      return null;
    }
  }
}

function Line({ part }: { part: ToolPartView }) {
  const locale = useAssistantLocale();
  const label = useToolLabel(part.name, part.input);
  const { tone, mark } = MARKS[part.state];
  const answered = part.asked === "question" && part.state === "output_available";

  return (
    <>
      <span className={clsx("drawboy-call-mark", `drawboy-tone-${tone}`)}>{mark}</span>

      <span className="drawboy-call-words">
        <span className="drawboy-call-act">
          <span className="drawboy-call-label">{label}</span>

          <span className="drawboy-call-subject">
            <ToolSubject input={part.input} name={part.name} />
          </span>

          <span className={clsx("drawboy-call-state", `drawboy-tone-${tone}`)}>
            {answered ? locale.questionAnswered : locale.toolStates[part.state]}
          </span>
        </span>

        <Aside part={part} />
      </span>
    </>
  );
}

/**
 * The line of one call, opening onto its detail where it has any.
 */
export function CallLine({ part }: { part: ToolPartView }) {
  const [opened, setOpened] = useViewState("call", false);
  const detail = useToolDetail(part);
  const bodyId = useId();

  if (detail === null) {
    return (
      <div className="drawboy-call drawboy-edged" data-state={part.state}>
        <div className="drawboy-call-line"><Line part={part} /></div>
      </div>
    );
  }

  return (
    <div className="drawboy-call drawboy-edged" data-state={part.state}>
      <UnstyledButton aria-controls={bodyId} aria-expanded={opened} className="drawboy-call-line" onClick={() => setOpened(!opened)}>
        <Line part={part} />
        <IconChevronDown className={clsx("drawboy-chevron drawboy-tone-muted", opened && "drawboy-chevron-flip")} size={14} />
      </UnstyledButton>

      <Collapse expanded={opened} id={bodyId} keepMounted={false}>
        <div className="drawboy-call-detail">{detail}</div>
      </Collapse>
    </div>
  );
}
