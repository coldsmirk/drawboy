// The interaction cards a turn parks on: the model's clarifying questions (QuestionCard) and a
// mutating tool's approval request (ApprovalCard). Rendered between the transcript and the
// composer — answering resumes the same turn in place. A card stays mounted while its answer
// travels (inert), so an answer that fails leaves every draft as it was; answers are held to
// the server's size limit before they are sent. The card takes focus when it appears — unless
// the user is busy elsewhere on the page — and hands it back to the composer when it goes.

import type { InteractionAnswer, PendingInteraction } from "@coldsmirk/drawboy-core";

import type { InteractionCardProps, InteractionRenderer } from "./context";

import { Badge, Button, Checkbox, Group, Radio, ScrollArea, Stack, Text, TextInput } from "@mantine/core";
import clsx from "clsx";
import { useEffect, useRef, useState } from "react";

import { RenderBoundary } from "./boundary";
import { JsonBlock } from "./code-block";
import {
  useAssistant,
  useAssistantLocale,
  useAssistantSelector,
  useAssistantUi,
  useComposerFocus
} from "./context";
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

const EMPTY_DRAFT: QuestionDraft = { selected: [], otherText: "" };

function isQuestion(value: unknown): value is CardQuestion {
  if (typeof value !== "object" || value === null) {
    return false;
  }

  const {
    question,
    options,
    multi_select: multiSelect
  } = value as Record<string, unknown>;

  return typeof question === "string"
    && typeof multiSelect === "boolean"
    && Array.isArray(options)
    && options.every(option => typeof (option as { label?: unknown } | null)?.label === "string");
}

function parseQuestions(payload: unknown): CardQuestion[] {
  const questions = (payload as { questions?: unknown } | null)?.questions;

  return Array.isArray(questions) ? questions.filter(question => isQuestion(question)) : [];
}

/**
 * An answer's size as the server measures it: its JSON, in UTF-8 bytes.
 */
function answerBytes(answer: InteractionAnswer): number {
  return new TextEncoder().encode(JSON.stringify(answer)).length;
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

function QuestionField({
  question,
  ordinal,
  draft,
  disabled,
  onChange
}: {
  question: CardQuestion;
  /**
   * The 1-based position shown before the question — null when the card has a single question.
   */
  ordinal: number | null;
  draft: QuestionDraft;
  disabled: boolean;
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
          disabled={disabled}
          label={option.label}
          multi={question.multi_select}
          value={option.label}
        />
      ))}

      <OptionRow
        disabled={disabled}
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
              disabled={disabled}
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

export interface CardProps {
  pending: PendingInteraction;
  answering: boolean;
  answer: (answer: InteractionAnswer) => void;
}

export function QuestionCard({
  pending,
  answering,
  answer
}: CardProps) {
  const locale = useAssistantLocale();
  const maxBytes = useAssistantSelector(state => state.assistant?.limits.max_answer_bytes ?? null);
  const questions = parseQuestions(pending.payload);
  const [drafts, setDrafts] = useState<QuestionDraft[]>(() => questions.map(() => EMPTY_DRAFT));

  const complete = drafts.every(draft => draft.selected.some(value => value !== OTHER_OPTION)
    || (draft.selected.includes(OTHER_OPTION) && draft.otherText.trim() !== ""));
  const reply: InteractionAnswer = {
    answers: questions.map((question, index) => {
      const draft = drafts[index] ?? EMPTY_DRAFT;
      const selected = draft.selected.map(value => value === OTHER_OPTION ? draft.otherText.trim() : value);

      return { question: question.question, selected };
    })
  };
  const bytes = answerBytes(reply);
  // The limit the answer exceeds, when it does.
  const exceeded = maxBytes !== null && bytes > maxBytes ? maxBytes : null;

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
              disabled={answering}
              draft={drafts[index] ?? EMPTY_DRAFT}
              ordinal={questions.length > 1 ? index + 1 : null}
              question={question}
              onChange={draft => setDrafts(current => current.map((entry, at) => at === index ? draft : entry))}
            />
          ))}
        </Stack>
      </ScrollArea>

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
          loading={answering}
          size="xs"
          onClick={() => answer(reply)}
        >
          {locale.submitAnswers}
        </Button>
      </Group>
    </Stack>
  );
}

/**
 * How many lines the arguments render as (the floor applies only to more than a few).
 */
function argumentLines(payload: unknown): number {
  return (JSON.stringify(payload, null, 2) ?? "").split("\n").length;
}

export function ApprovalCard({
  pending,
  answering,
  answer
}: CardProps) {
  const locale = useAssistantLocale();
  const { tools } = useAssistantUi();
  const Subject = tools[pending.name]?.subject;
  // Which verdict is on its way (its button shows the wait).
  const [verdict, setVerdict] = useState<boolean | null>(null);

  function decide(approved: boolean) {
    setVerdict(approved);
    answer({ approved });
  }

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

      {/* The action on its own line and the explanation under it: no separator to spell in a
          locale's punctuation. */}
      <div>
        <Text fw={600} size="sm">
          {tools[pending.name]?.label ?? locale.builtinToolLabels[pending.name] ?? pending.name}

          {Subject
            ? (
                <Text inherit component="span">
                  {" "}

                  <RenderBoundary fallback={null} resetKey={pending.payload}>
                    <Subject input={pending.payload} />
                  </RenderBoundary>
                </Text>
              )
            : null}
        </Text>

        <Text c="dimmed" mt={2} size="sm">
          {locale.approvalExplanation}
        </Text>
      </div>

      <ScrollArea className={clsx("drawboy-card-arguments", argumentLines(pending.payload) > 4 && "drawboy-card-arguments-tall")}>
        <JsonBlock maxHeight={240} value={pending.payload} />
      </ScrollArea>

      <Group gap="sm" justify="flex-end">
        <Button
          disabled={answering && verdict !== false}
          leftSection={<IconX size={16} />}
          loading={answering && verdict === false}
          size="xs"
          variant="default"
          onClick={() => decide(false)}
        >
          {locale.deny}
        </Button>

        <Button
          disabled={answering && verdict !== true}
          leftSection={<IconCheck size={16} />}
          loading={answering && verdict === true}
          size="xs"
          onClick={() => decide(true)}
        >
          {locale.approve}
        </Button>
      </Group>
    </Stack>
  );
}

// A host card, called as a component so a throw lands in the boundary around it.
function HostCard({ render, card }: { render: InteractionRenderer; card: InteractionCardProps }) {
  return render(card);
}

/**
 * The pending interaction card, when any — mounted between the transcript and the composer. A
 * tool's own `interaction` renderer, else the host's renderer for the card's kind, replaces the
 * default card; one that throws falls back to it.
 */
export function InteractionCard() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const { tools, interactionRenderers } = useAssistantUi();
  const pending = useAssistantSelector(state => state.pendingInteraction);
  const answering = useAssistantSelector(state => state.answering);
  const composerFocus = useComposerFocus();
  const frame = useRef<HTMLDivElement>(null);
  // Focus sat in the card when it last moved: lost with the card (a removed element blurs with
  // no successor), it returns to the composer.
  const focusInside = useRef(false);
  const pendingId = pending?.id;

  useEffect(() => {
    const node = frame.current;

    if (pendingId === undefined || !node) {
      return;
    }

    const active = document.activeElement;
    const idle = active === null || active === document.body;
    const inPanel = node.closest(".drawboy-panel")?.contains(active) ?? false;

    if (idle || inPanel) {
      node.focus();
    }
  }, [pendingId]);

  useEffect(() => {
    if (pendingId !== undefined || !focusInside.current) {
      return;
    }

    focusInside.current = false;

    const active = document.activeElement;

    if (active === null || active === document.body) {
      composerFocus.current?.();
    }
  }, [pendingId, composerFocus]);

  if (!pending) {
    return null;
  }

  const answer = (reply: InteractionAnswer) => {
    void client.answerInteraction(reply);
  };

  const fallback = pending.kind === "question"
    ? <QuestionCard answer={answer} answering={answering} pending={pending} />
    : <ApprovalCard answer={answer} answering={answering} pending={pending} />;
  const custom = tools[pending.name]?.interaction ?? interactionRenderers[pending.kind];
  const card: InteractionCardProps = {
    id: pending.id,
    toolCallId: pending.toolCallId,
    kind: pending.kind,
    name: pending.name,
    payload: pending.payload,
    answering,
    answer
  };

  return (
    <div
      key={pending.id}
      ref={frame}
      aria-label={pending.kind === "question" ? locale.questionTitle : locale.approvalTitle}
      className={clsx("drawboy-card-frame", `drawboy-card-frame-${pending.kind}`)}
      role="region"
      tabIndex={-1}
      onBlur={event => {
        // Only a move elsewhere clears it; a card removed under focus blurs with no successor.
        if (event.relatedTarget !== null && !event.currentTarget.contains(event.relatedTarget)) {
          focusInside.current = false;
        }
      }}
      onFocus={() => {
        focusInside.current = true;
      }}
    >
      {custom
        ? (
            <RenderBoundary fallback={fallback} resetKey={pending}>
              <HostCard card={card} render={custom} />
            </RenderBoundary>
          )
        : fallback}
    </div>
  );
}
