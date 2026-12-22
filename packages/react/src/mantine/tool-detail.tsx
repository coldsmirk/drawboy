// What a call asks and what it left, in full: what an approval card shows of it, and what its line
// opens onto. By default an approval's arguments by name and a question's answers — words, never
// the wire's JSON, which a host asks for with ToolJson.

import type { ToolPart } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import type { AnsweredQuestion } from "../answers";
import type { ToolCallProps } from "../faces";

import { Stack, Text } from "@mantine/core";

import { answeredQuestions } from "../answers";
import { RenderBoundary } from "../boundary";
import { useAssistantLocale, useAssistantUi } from "../context";
import { faceMember } from "../faces";
import { ViewStateScope } from "../view-state";
import { useWaitingCard } from "../waiting-card";
import { JsonBlock } from "./code-block";

function JsonSection({
  id,
  label,
  value,
  clipped = false
}: { id: string; label: ReactNode; value: unknown; clipped?: boolean }) {
  const locale = useAssistantLocale();

  return (
    <Stack gap={4}>
      <Text c="dimmed" size="xs">
        {label}
      </Text>

      <ViewStateScope id={id}>
        <JsonBlock maxHeight={200} value={value} />
      </ViewStateScope>

      {clipped
        ? (
            <Text c="dimmed" size="xs">
              {locale.toolClipped}
            </Text>
          )
        : null}
    </Stack>
  );
}

/**
 * A call's arguments and what came of it, as the view was given them: JSON, for a developer to read.
 * Nothing in the kit draws it unasked: a host gives it as the `detail` of a tool, or of every tool.
 */
export function ToolJson({ call }: ToolCallProps) {
  const locale = useAssistantLocale();

  return (
    <Stack gap="xs">
      <JsonSection
        id="input"
        value={call.input}
        label={(
          <>
            {locale.toolInput}
            {" "}
            <span className="drawboy-mono">{call.name}</span>
          </>
        )}
      />

      {"output" in call ? <JsonSection clipped={call.clipped} id="output" label={locale.toolOutput} value={call.output} /> : null}
      {"error" in call ? <JsonSection clipped={call.clipped} id="error" label={locale.toolError} value={call.error} /> : null}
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

/**
 * A call's arguments, each by its name: what an approval shows where the host has no words for the
 * tool.
 */
export function ToolArguments({ input }: { input: unknown }) {
  return <Value value={input} />;
}

function hasArguments(input: unknown): boolean {
  return typeof input === "object" && input !== null && Object.keys(input).length > 0;
}

function Answers({ answered }: { answered: AnsweredQuestion[] }) {
  return (
    <dl className="drawboy-answers">
      {answered.map(({ question, answers }, index) => (
        <div key={index}>
          <dt>{question}</dt>
          <dd><Value value={answers.length === 1 ? answers[0] : answers} /></dd>
        </div>
      ))}
    </dl>
  );
}

// What the kit shows of a call the host says nothing of: what it asked, and what it was told.
function defaultDetail(call: ToolPart): ReactNode {
  const approved = call.interactions?.some(interaction => interaction.kind === "approval") ?? false;
  const answered = answeredQuestions(call);
  const showsArguments = approved && hasArguments(call.input);

  if (!showsArguments && answered.length === 0) {
    return null;
  }

  return (
    <>
      {showsArguments ? <ToolArguments input={call.input} /> : null}
      {answered.length > 0 ? <Answers answered={answered} /> : null}
    </>
  );
}

/**
 * A call's detail; `null` where there is nothing to show of it.
 */
export function useToolDetail(call: ToolPart): ReactNode {
  const Detail = faceMember(call.name, "detail", useAssistantUi());
  const waiting = useWaitingCard(call);
  const fallback = defaultDetail(call);

  return Detail
    ? (
        <RenderBoundary fallback={fallback} resetKey={call}>
          <Detail call={call} waiting={waiting} />
        </RenderBoundary>
      )
    : fallback;
}
