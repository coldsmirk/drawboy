// The interaction cards a turn parks on: the model's clarifying questions (QuestionCard) and a
// mutating tool's approval request (ApprovalCard). Rendered between the transcript and the
// composer — answering resumes the same turn in place. One card at a time (tools run
// sequentially inside a turn).

import type { PendingInteraction } from "@coldsmirk/drawboy-core";

import { Badge, Button, Checkbox, Group, Radio, ScrollArea, Stack, Text, TextInput } from "@mantine/core";
import clsx from "clsx";
import { useState } from "react";

import { JsonBlock } from "./code-block";
import { useAssistant, useAssistantLocale, useAssistantState, useAssistantUi } from "./context";
import { IconCheck, IconQuestion, IconShield, IconX } from "./icons";

/**
 * The free-text sentinel every question offers besides the model's options.
 */
const OTHER_OPTION = "__other__";

interface CardQuestion {
  question: string;
  options: Array<{ label: string; description?: string }>;
  multi_select: boolean;
}

interface QuestionDraft {
  selected: string[];
  otherText: string;
}

function parseQuestions(payload: unknown): CardQuestion[] {
  const questions = (payload as { questions?: unknown } | null)?.questions;

  return Array.isArray(questions) ? questions as CardQuestion[] : [];
}

// One selectable row. The Card variants make the WHOLE row — control, label, description, and
// the whitespace between — the click target with a pointer cursor; plain Radio/Checkbox only
// react on the control and label text, and follow the host theme's `cursorType` (arrow by
// default) everywhere.
function OptionRow({
  multi,
  value,
  label,
  description
}: {
  multi: boolean;
  value: string;
  label: string;
  description?: string;
}) {
  const { Card, Indicator } = multi ? Checkbox : Radio;

  return (
    <Card className="drawboy-option" value={value} withBorder={false}>
      <Group align="flex-start" gap={10} wrap="nowrap">
        <Indicator mt={2} size="sm" />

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

function QuestionField({
  question,
  ordinal,
  draft,
  onChange
}: {
  question: CardQuestion;
  /**
   * The 1-based position shown before the question — null when the card has a single question.
   */
  ordinal: number | null;
  draft: QuestionDraft;
  onChange: (draft: QuestionDraft) => void;
}) {
  const locale = useAssistantLocale();
  const otherActive = draft.selected.includes(OTHER_OPTION);

  const options = (
    <Stack gap={2}>
      {question.options.map(option => (
        <OptionRow
          key={option.label}
          description={option.description}
          label={option.label}
          multi={question.multi_select}
          value={option.label}
        />
      ))}

      <OptionRow
        label={locale.questionOtherOption}
        multi={question.multi_select}
        value={OTHER_OPTION}
      />
    </Stack>
  );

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

        {question.multi_select
          ? (
              <Badge size="xs" variant="light">
                {locale.questionMultiSelectBadge}
              </Badge>
            )
          : null}
      </Group>

      {question.multi_select
        ? (
            <Checkbox.Group
              value={draft.selected}
              onChange={selected => onChange({ ...draft, selected })}
            >
              {options}
            </Checkbox.Group>
          )
        : (
            <Radio.Group
              value={draft.selected[0] ?? null}
              onChange={value => onChange({ ...draft, selected: [value] })}
            >
              {options}
            </Radio.Group>
          )}

      {otherActive
        ? (
            <TextInput
              autoFocus
              ml={40}
              placeholder={locale.questionOtherPlaceholder}
              size="sm"
              value={draft.otherText}
              onChange={event => onChange({ ...draft, otherText: event.currentTarget.value })}
            />
          )
        : null}
    </Stack>
  );
}

export function QuestionCard({ pending }: { pending: PendingInteraction }) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const questions = parseQuestions(pending.payload);
  const [drafts, setDrafts] = useState<QuestionDraft[]>(() => questions.map(() => {
    return { selected: [], otherText: "" };
  }));

  const complete = drafts.every(draft => draft.selected.some(value => value !== OTHER_OPTION)
    || (draft.selected.includes(OTHER_OPTION) && draft.otherText.trim() !== ""));

  function submit() {
    const answers = questions.map((question, index) => {
      const draft = drafts[index] ?? { selected: [], otherText: "" };
      const selected = draft.selected.map(value => value === OTHER_OPTION ? draft.otherText.trim() : value);

      return { question: question.question, selected };
    });

    client.answerInteraction({ answers });
  }

  return (
    <Stack className="drawboy-card drawboy-card-question" gap="sm">
      <Group gap="xs">
        <IconQuestion className="drawboy-tone-waiting" size={16} />

        <Text fw={600} size="sm">
          {locale.questionTitle}
        </Text>
      </Group>

      <ScrollArea
        className={clsx(
          "drawboy-card-questions",
          // The scroll floor, only when the natural content is taller than it (a lone
          // free-text question is shorter — a floor there would pad blank space).
          (questions.length > 1 || (questions[0]?.options.length ?? 0) >= 2)
          && "drawboy-card-questions-tall"
        )}
      >
        <Stack gap="md">
          {questions.map((question, index) => (
            <QuestionField
              key={index}
              draft={drafts[index] ?? { selected: [], otherText: "" }}
              ordinal={questions.length > 1 ? index + 1 : null}
              question={question}
              onChange={draft => setDrafts(current => current.map((entry, at) => at === index ? draft : entry))}
            />
          ))}
        </Stack>
      </ScrollArea>

      <Group justify="flex-end">
        <Button disabled={!complete} leftSection={<IconCheck size={16} />} size="xs" onClick={submit}>
          {locale.submitAnswers}
        </Button>
      </Group>
    </Stack>
  );
}

export function ApprovalCard({ pending }: { pending: PendingInteraction }) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const { tools } = useAssistantUi();

  return (
    <Stack className="drawboy-card drawboy-card-approval" gap="sm">
      <Group gap="xs">
        <IconShield className="drawboy-tone-waiting" size={16} />

        <Text fw={600} size="sm">
          {locale.approvalTitle}
        </Text>

        <Badge size="xs" variant="light">
          {locale.approvalBadge}
        </Badge>
      </Group>

      <Text size="sm">
        <Text component="span" fw={600}>
          {tools[pending.name]?.label ?? locale.builtinToolLabels[pending.name] ?? pending.name}
        </Text>

        {" — "}
        {locale.approvalExplanation}
      </Text>

      <JsonBlock maxHeight={240} value={pending.payload} />

      <Group gap="sm" justify="flex-end">
        <Button
          leftSection={<IconX size={16} />}
          size="xs"
          variant="default"
          onClick={() => client.answerInteraction({ approved: false })}
        >
          {locale.deny}
        </Button>

        <Button
          leftSection={<IconCheck size={16} />}
          size="xs"
          onClick={() => client.answerInteraction({ approved: true })}
        >
          {locale.approve}
        </Button>
      </Group>
    </Stack>
  );
}

/**
 * The pending interaction card, when any — mounted between the transcript and the composer. A
 * host `interactionRenderers` entry (keyed by kind or tool name) replaces the default card.
 */
export function InteractionCard() {
  const client = useAssistant();
  const { interactionRenderers } = useAssistantUi();
  const pending = useAssistantState().pendingInteraction;

  if (!pending) {
    return null;
  }

  const custom = interactionRenderers[pending.name] ?? interactionRenderers[pending.kind];

  if (custom) {
    return (
      <>
        {custom({
          id: pending.id,
          kind: pending.kind,
          name: pending.name,
          payload: pending.payload,
          answer: response => {
            client.answerInteraction(response);
          }
        })}
      </>
    );
  }

  return pending.kind === "question"
    ? <QuestionCard key={pending.id} pending={pending} />
    : <ApprovalCard key={pending.id} pending={pending} />;
}
