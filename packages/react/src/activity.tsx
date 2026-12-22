// What a turn looked at, in one line: what it is doing while it does it, what it did once it has,
// and what came of it. Opened, one line per call, and the reasoning between them.

import type { ActivityStep, ToolPart } from "./transcript-blocks";

import { Collapse, UnstyledButton } from "@mantine/core";
import clsx from "clsx";
import { memo, useId } from "react";

import { useAssistantLocale, useAssistantSelector, useAssistantUi } from "./context";
import { IconChevronDown } from "./icons";
import { Reasoning } from "./reasoning";
import { useToolDetail } from "./tool-detail";
import { commonWords, Phrase, ToolEnding, ToolIcon, ToolOutcome, ToolSaid } from "./tool-words";
import { underWay } from "./transcript-blocks";
import { useViewState, ViewStateScope } from "./view-state";
import { Working } from "./working";

export interface ActivityProps {
  steps: ActivityStep[];
  /**
   * The turn is at these steps now.
   */
  live: boolean;
}

function callsOf(steps: ActivityStep[]): ToolPart[] {
  return steps.map(step => step.part).filter(part => part.type === "tool");
}

// The calls in a line: a lone one with its result; of several, each by what it did — once for those
// that say and ended the same — and how it ended where it did not succeed.
function Summary({ calls }: { calls: ToolPart[] }) {
  const { tools, locale } = useAssistantUi();
  const [only, ...others] = calls;

  if (only !== undefined && others.length === 0) {
    return (
      <>
        <ToolSaid part={only} />
        <ToolOutcome part={only} />
      </>
    );
  }

  const said = new Set<string>();
  const told = calls.filter(call => {
    const words = commonWords(call, tools, locale);

    if (words === null) {
      return true;
    }

    const repeated = said.has(words);

    said.add(words);

    return !repeated;
  });

  // A call a host leaves unsaid draws nothing: the separator stands between those that say
  // something, which the stylesheet can tell and this cannot.
  return told.map(call => (
    <span key={call.tool_call_id} className="drawboy-told" data-separator={locale.callSeparator}>
      <ToolSaid part={call} />
      <ToolEnding part={call} />
    </span>
  ));
}

function CallStep({ part }: { part: ToolPart }) {
  const { tools } = useAssistantUi();
  const [opened, setOpened] = useViewState("step", false);
  const detail = useToolDetail(part);
  const bodyId = useId();
  const words = (
    <>
      <ToolSaid part={part} />
      <ToolOutcome part={part} />
    </>
  );

  return (
    <li className="drawboy-step">
      <ToolIcon name={part.name} />

      <div className="drawboy-step-words">
        {detail === null
          ? words
          : (
              <UnstyledButton aria-controls={bodyId} aria-expanded={opened} className="drawboy-step-toggle" onClick={() => setOpened(!opened)}>
                <span>{words}</span>
                <IconChevronDown className={clsx("drawboy-chevron drawboy-tone-muted", opened && "drawboy-chevron-flip")} size={12} />
              </UnstyledButton>
            )}

        <Phrase part={part} phrase={tools[part.name]?.criteria}>
          {said => <span className="drawboy-step-criteria">{said}</span>}
        </Phrase>

        {detail === null
          ? null
          : (
              <Collapse expanded={opened} id={bodyId} keepMounted={false}>
                <div className="drawboy-step-detail">{detail}</div>
              </Collapse>
            )}
      </div>
    </li>
  );
}

function ActivityView({ steps, live }: ActivityProps) {
  const locale = useAssistantLocale();
  // A provider hiccup has a line of its own, at the transcript's tail.
  const retrying = useAssistantSelector(state => state.retry !== null);
  const [opened, setOpened] = useViewState("activity", false);
  const bodyId = useId();
  const calls = callsOf(steps);
  const current = calls.find(call => underWay(call.state));

  return (
    <div className="drawboy-activity">
      <UnstyledButton aria-controls={bodyId} aria-expanded={opened} className="drawboy-activity-line" onClick={() => setOpened(!opened)}>
        {live && !retrying
          ? <Working>{current ? <ToolSaid part={current} /> : locale.thinking}</Working>
          : <span className="drawboy-truncate"><Summary calls={calls} /></span>}

        <IconChevronDown className={clsx("drawboy-chevron", opened && "drawboy-chevron-flip")} size={14} />
      </UnstyledButton>

      <Collapse expanded={opened} id={bodyId} keepMounted={false}>
        <ul className="drawboy-steps">
          {steps.map((step, index) => (
            <ViewStateScope key={step.key} id={step.key}>
              {step.part.type === "tool"
                ? <CallStep part={step.part} />
                : (
                    <li className="drawboy-step">
                      <Reasoning live={live && index === steps.length - 1} text={step.part.text} />
                    </li>
                  )}
            </ViewStateScope>
          ))}
        </ul>
      </Collapse>
    </div>
  );
}

/**
 * A run of calls that ask nothing of the user. Memoized by its steps, which the reducer keeps
 * referentially stable: the prose streaming after it re-renders nothing here.
 */
export const Activity = memo(ActivityView, (before, after) => before.live === after.live
  && before.steps.length === after.steps.length
  && before.steps.every((step, index) => step.part === after.steps[index]?.part));

Activity.displayName = "Activity";
