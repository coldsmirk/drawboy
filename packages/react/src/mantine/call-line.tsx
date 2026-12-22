// A call in a line of its own: the act, what it was on, and what came of it, in words. Opened, it
// shows what it asked and what it left.

import type { ToolPart, ToolState } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import { Collapse, Loader, UnstyledButton } from "@mantine/core";
import clsx from "clsx";
import { useId } from "react";

import { useAssistantLocale } from "../context";
import {
  IconChevronDown,
  IconCircleCheck,
  IconCircleMinus,
  IconCircleQuestion,
  IconCircleSlash,
  IconCircleX
} from "../icons";
import { ToolPhrase, ToolSubject, useToolLabel } from "../tool-words";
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
  not_executed: { tone: "muted", mark: <IconCircleMinus /> }
};

function Aside({ children }: { children: ReactNode }) {
  return <span className="drawboy-call-aside">{children}</span>;
}

function Line({ call }: { call: ToolPart }) {
  const locale = useAssistantLocale();
  const { label } = useToolLabel(call);
  const { tone, mark } = MARKS[call.state];
  // A call that only asked has answers to show for it, and no act that was done.
  const answered = call.state === "output_available" && (call.interactions?.every(interaction => interaction.kind === "question") ?? false);

  return (
    <>
      <span className={clsx("drawboy-call-mark", `drawboy-tone-${tone}`)}>{mark}</span>

      <span className="drawboy-call-words">
        <span className="drawboy-call-act">
          <span className="drawboy-call-label">{label}</span>
          <span className="drawboy-call-subject"><ToolSubject call={call} /></span>

          <span className={clsx("drawboy-call-state", `drawboy-tone-${tone}`)}>
            {answered ? locale.questionAnswered : locale.toolStates[call.state]}

            {call.state === "output_available"
              ? (
                  <ToolPhrase call={call} member="result">
                    {said => (
                      <>
                        {locale.resultSeparator}
                        {said}
                      </>
                    )}
                  </ToolPhrase>
                )
              : null}
          </span>
        </span>

        <ToolPhrase call={call} member="description">{said => <Aside>{said}</Aside>}</ToolPhrase>
        {call.state === "output_unknown" ? <Aside>{locale.unknownOutcome}</Aside> : null}
      </span>
    </>
  );
}

/**
 * The line of one call, opening onto its detail where it has any.
 */
export function CallLine({ call }: { call: ToolPart }) {
  const [opened, setOpened] = useViewState("call", false);
  const detail = useToolDetail(call);
  const bodyId = useId();

  if (detail === null) {
    return (
      <div className="drawboy-call drawboy-edged" data-state={call.state}>
        <div className="drawboy-call-line"><Line call={call} /></div>
      </div>
    );
  }

  return (
    <div className="drawboy-call drawboy-edged" data-state={call.state}>
      <UnstyledButton aria-controls={bodyId} aria-expanded={opened} className="drawboy-call-line" onClick={() => setOpened(!opened)}>
        <Line call={call} />
        <IconChevronDown className={clsx("drawboy-chevron drawboy-tone-muted", opened && "drawboy-chevron-flip")} size={14} />
      </UnstyledButton>

      <Collapse expanded={opened} id={bodyId} keepMounted={false}>
        <div className="drawboy-call-detail">{detail}</div>
      </Collapse>
    </div>
  );
}
