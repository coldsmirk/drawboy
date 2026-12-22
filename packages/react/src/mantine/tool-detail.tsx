// What a call asks and what it left, in full: what an approval card shows of it, and what its line
// opens onto. By default an approval's arguments by name and a question's answers — words, never
// the wire's JSON, which a host asks for with <ToolJson>.

import type { ReactNode } from "react";

import type { ToolPartView, ToolRenderer } from "../context";

import { Stack, Text } from "@mantine/core";

import { RenderBoundary } from "../boundary";
import { useAssistantLocale, useAssistantUi } from "../context";
import { ViewStateScope } from "../view-state";
import { JsonBlock, SummaryBlock } from "./code-block";

// Rendered as a component, so a host's renderer may use hooks and a throw lands in the boundary.
function HostDetail({ render, part }: { render: ToolRenderer; part: ToolPartView }) {
  return render(part);
}

/**
 * A call's arguments and answer as they went over the wire. Nothing in the kit draws it unasked:
 * a host gives it as a tool's `detail`, or for every tool as the provider's `toolDetail`.
 */
export function ToolJson({ part }: { part: ToolPartView }) {
  const locale = useAssistantLocale();

  return (
    <Stack gap="xs">
      <Stack gap={4}>
        <Text c="dimmed" size="xs">
          {locale.toolInput}
          {" "}
          <span className="drawboy-mono">{part.name}</span>
        </Text>

        <ViewStateScope id="input">
          <JsonBlock maxHeight={160} value={part.input} />
        </ViewStateScope>
      </Stack>

      {part.summary === undefined
        ? null
        : (
            <Stack gap={4}>
              <Text c="dimmed" size="xs">
                {locale.toolOutput}
              </Text>

              <ViewStateScope id="output">
                <SummaryBlock summary={part.summary} />
              </ViewStateScope>
            </Stack>
          )}
    </Stack>
  );
}

function Value({ value }: { value: unknown }): ReactNode {
  if (value === null || value === undefined || value === "") {
    return <span className="drawboy-tone-muted">–</span>;
  }

  if (Array.isArray(value)) {
    return (
      <ul className="drawboy-values">
        {value.map((item: unknown, index) => <li key={index}><Value value={item} /></li>)}
      </ul>
    );
  }

  return typeof value === "object" ? <Fields fields={Object.entries(value)} /> : String(value);
}

function Fields({ fields }: { fields: Array<[string, unknown]> }) {
  return (
    <dl className="drawboy-fields">
      {fields.map(([name, value]) => (
        <div key={name} className="drawboy-field">
          <dt>{name}</dt>
          <dd><Value value={value} /></dd>
        </div>
      ))}
    </dl>
  );
}

function hasArguments(input: unknown): boolean {
  return typeof input === "object" && input !== null && Object.keys(input).length > 0;
}

/**
 * A call's arguments, each by its name: what an approval shows where the host has no words for the
 * tool.
 */
export function ToolArguments({ input }: { input: unknown }) {
  return <Value value={input} />;
}

interface Answered {
  question: string;
  selected: string[];
}

function isAnswered(value: unknown): value is Answered {
  const { question, selected } = (value ?? {}) as Record<string, unknown>;

  return typeof question === "string" && Array.isArray(selected) && selected.every(choice => typeof choice === "string");
}

// The answers a question's output carries, as the built-in question tool writes them.
function answersIn(summary: string | undefined): Answered[] {
  try {
    const { answers } = JSON.parse(summary ?? "null") as { answers?: unknown };

    return Array.isArray(answers) ? answers.filter(answer => isAnswered(answer)) : [];
  } catch {
    return [];
  }
}

function Answers({ answers }: { answers: Answered[] }) {
  return (
    <dl className="drawboy-answers">
      {answers.map((answer, index) => (
        <div key={index}>
          <dt>{answer.question}</dt>
          <dd><Value value={answer.selected.length === 1 ? answer.selected[0] : answer.selected} /></dd>
        </div>
      ))}
    </dl>
  );
}

// What the kit shows of a call no host has a face for.
function defaultDetail(part: ToolPartView): ReactNode {
  if (part.asked === "approval") {
    return hasArguments(part.input) ? <ToolArguments input={part.input} /> : null;
  }

  const answers = part.asked === "question" ? answersIn(part.summary) : [];

  return answers.length > 0 ? <Answers answers={answers} /> : null;
}

/**
 * A call's detail; `null` where there is nothing to show of it.
 */
export function useToolDetail(part: ToolPartView): ReactNode {
  const { tools, toolDetail } = useAssistantUi();
  const render = tools[part.name]?.detail ?? toolDetail;
  const fallback = defaultDetail(part);

  return render
    ? (
        <RenderBoundary fallback={fallback} resetKey={part}>
          <HostDetail part={part} render={render} />
        </RenderBoundary>
      )
    : fallback;
}
