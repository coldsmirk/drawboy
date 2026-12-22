// The questions a call asks of the user: options to choose from, and room to answer in words of
// their own. What they chose goes back by its id, and what they typed as text.

import type { Answer, Question, QuestionAnswer } from "@coldsmirk/drawboy-core";

import type { ToolCardProps } from "../faces";

import { Badge, Button, Checkbox, Group, Radio, Stack, Text, TextInput } from "@mantine/core";
import clsx from "clsx";
import { useState } from "react";

import { answerBytes } from "../answers";
import { useAssistantLocale, useAssistantSelector } from "../context";
import { IconCheck } from "../icons";
import { CardHead } from "./card-head";

/**
 * What the user has put down for one question so far.
 */
interface Entry {
  /**
   * The rows ticked, by their values.
   */
  ticked: string[];
  text: string;
}

const BLANK: Entry = { ticked: [], text: "" };

/**
 * The row that opens onto words of the user's own; an option's value is never it.
 */
const OTHER = "other";

function valueOf(optionId: string): string {
  return `option:${optionId}`;
}

// A question without options is answered in words alone.
function asksForWords(question: Question, entry: Entry): boolean {
  return question.options.length === 0 || entry.ticked.includes(OTHER);
}

function answerOf(question: Question, entry: Entry): Answer {
  const answer: Answer = {
    question_id: question.id,
    selected: question.options.map(option => option.id).filter(id => entry.ticked.includes(valueOf(id)))
  };
  const text = asksForWords(question, entry) ? entry.text.trim() : "";

  return text === "" ? answer : { ...answer, text };
}

// One selectable row. The Card variants make the WHOLE row — control, label, description, and
// the whitespace between — the click target with a pointer cursor; plain Radio/Checkbox only
// react on the control and label text, and follow the host theme's `cursorType` (arrow by
// default) everywhere.
function OptionRow({
  multi,
  value,
  label,
  description,
  disabled
}: {
  multi: boolean;
  value: string;
  label: string;
  description?: string;
  disabled: boolean;
}) {
  const { Card, Indicator } = multi ? Checkbox : Radio;

  return (
    <Card className="drawboy-option" disabled={disabled} value={value} withBorder={false}>
      <Group align="flex-start" gap={10} wrap="nowrap">
        <Indicator disabled={disabled} mt={2} size="sm" />

        <div>
          <Text size="sm">{label}</Text>

          {description
            ? (
                <Text c="dimmed" size="xs">
                  {description}
                </Text>
              )
            : null}
        </div>
      </Group>
    </Card>
  );
}

interface FieldProps {
  question: Question;
  entry: Entry;
  disabled: boolean;
  onChange: (entry: Entry) => void;
}

function Options({
  question,
  entry,
  disabled,
  onChange
}: FieldProps) {
  const locale = useAssistantLocale();
  const { multi_select: multi, options } = question;
  const rows = (
    <Stack gap={2}>
      {options.map(option => (
        <OptionRow
          key={option.id}
          description={option.description}
          disabled={disabled}
          label={option.label}
          multi={multi}
          value={valueOf(option.id)}
        />
      ))}

      <OptionRow disabled={disabled} label={locale.questionOtherOption} multi={multi} value={OTHER} />
    </Stack>
  );

  return multi
    ? (
        <Checkbox.Group aria-label={question.question} value={entry.ticked} onChange={ticked => onChange({ ...entry, ticked })}>
          {rows}
        </Checkbox.Group>
      )
    : (
        <Radio.Group aria-label={question.question} value={entry.ticked[0] ?? null} onChange={value => onChange({ ...entry, ticked: [value] })}>
          {rows}
        </Radio.Group>
      );
}

function QuestionField({
  ordinal,
  ...field
}: FieldProps & {
  /**
   * The 1-based position shown before the question; `null` where the card asks one alone.
   */
  ordinal: number | null;
}) {
  const locale = useAssistantLocale();
  const {
    question,
    entry,
    disabled,
    onChange
  } = field;
  const hasOptions = question.options.length > 0;

  return (
    <Stack gap="xs">
      <Group gap="xs">
        <Text fw={500} size="sm">
          {ordinal === null
            ? null
            : (
                <Text c="dimmed" component="span" fw={500} size="sm">
                  {ordinal}
                  {". "}
                </Text>
              )}

          {question.question}
        </Text>

        {question.multi_select && hasOptions
          ? (
              <Badge size="xs" variant="light">
                {locale.questionMultiSelectBadge}
              </Badge>
            )
          : null}
      </Group>

      {hasOptions ? <Options {...field} /> : null}

      {asksForWords(question, entry)
        ? (
            <TextInput
              aria-label={hasOptions ? locale.questionOtherOption : question.question}
              autoFocus={hasOptions}
              className={clsx(hasOptions && "drawboy-option-words")}
              disabled={disabled}
              placeholder={locale.questionOtherPlaceholder}
              size="sm"
              value={entry.text}
              onChange={event => onChange({ ...entry, text: event.currentTarget.value })}
            />
          )
        : null}
    </Stack>
  );
}

/**
 * The card of a call that asks questions.
 */
export function QuestionCard({
  questions,
  call,
  waiting
}: ToolCardProps & { questions: Question[] }) {
  const locale = useAssistantLocale();
  const maxBytes = useAssistantSelector(state => state.assistant?.limits.max_answer_bytes ?? null);
  const [entries, setEntries] = useState<ReadonlyMap<string, Entry>>(() => new Map());
  const answer: QuestionAnswer = { answers: questions.map(question => answerOf(question, entries.get(question.id) ?? BLANK)) };
  const complete = answer.answers.every(({ selected, text }) => selected.length > 0 || text !== undefined);
  const bytes = answerBytes(answer);
  // The limit the answer exceeds, when it does.
  const exceeded = maxBytes !== null && bytes > maxBytes ? maxBytes : null;

  return (
    <Stack className="drawboy-card drawboy-raised" gap="sm">
      <CardHead call={call} state={locale.interactionWaiting.question}>
        <span className="drawboy-call-label">{locale.questionTitle}</span>
      </CardHead>

      <Stack gap="md">
        {questions.map((question, index) => (
          <QuestionField
            key={question.id}
            disabled={waiting.answering}
            entry={entries.get(question.id) ?? BLANK}
            ordinal={questions.length > 1 ? index + 1 : null}
            question={question}
            onChange={entry => setEntries(current => new Map(current).set(question.id, entry))}
          />
        ))}
      </Stack>

      <Group gap="sm" justify="flex-end" wrap="nowrap">
        {exceeded === null
          ? null
          : (
              <Text c="red" role="status" size="xs">
                {locale.answerTooLong(bytes, exceeded)}
              </Text>
            )}

        <Button
          disabled={!complete || exceeded !== null}
          leftSection={<IconCheck size={16} />}
          loading={waiting.answering}
          size="xs"
          onClick={() => {
            void waiting.answer(answer);
          }}
        >
          {locale.submitAnswers}
        </Button>
      </Group>
    </Stack>
  );
}
