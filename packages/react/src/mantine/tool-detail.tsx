// What a call asks and what it left, in full: what an approval card shows of it, and what its line
// opens onto. By default an approval's arguments by name, a question's answers and the images its tool
// gave — words and pictures, never the wire's JSON, which a host asks for with ToolJson.

import type { ToolPart } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import type { AnsweredQuestion } from "../answers";
import type { ToolCallProps } from "../faces";

import { Group, Stack, Text } from "@mantine/core";

import { answeredQuestions } from "../answers";
import { RenderBoundary } from "../boundary";
import { useAssistantLocale, useAssistantUi } from "../context";
import { faceMember } from "../faces";
import { ViewStateScope } from "../view-state";
import { useWaitingCard } from "../waiting-card";
import { JsonBlock } from "./code-block";
import { ImageThumb } from "./image-thumb";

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
 * The images a call's tool gave beside its output, each of which opens at its full size; nothing for a
 * call that has none.
 */
export function ToolImages({ call }: Pick<ToolCallProps, "call">) {
  const locale = useAssistantLocale();

  return "images" in call && call.images !== undefined && call.images.length > 0
    ? (
        <Group align="flex-start" gap="xs">
          {call.images.map((image, index) => <ImageThumb key={index} alt={locale.toolImageAlt(index + 1)} src={image.src} />)}
        </Group>
      )
    : null;
}

/**
 * A call's arguments and what came of it, as the view was given them: JSON and images, for a developer to read.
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
      <ToolImages call={call} />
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

// What the kit shows of a call the host says nothing of: what it asked, what it was told, and what its
// tool drew.
function defaultDetail(call: ToolPart): ReactNode {
  const approved = call.interactions?.some(interaction => interaction.kind === "approval") ?? false;
  const answered = answeredQuestions(call);
  const showsArguments = approved && hasArguments(call.input);
  const drew = "images" in call;

  if (!showsArguments && answered.length === 0 && !drew) {
    return null;
  }

  return (
    <>
      {showsArguments ? <ToolArguments input={call.input} /> : null}
      {answered.length > 0 ? <Answers answered={answered} /> : null}
      <ToolImages call={call} />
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
