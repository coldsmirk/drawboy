// The interaction cards a turn parks on: the model's clarifying questions (QuestionCard) and a
// mutating tool's approval request (ApprovalCard). A card stands in the transcript at the call that
// waits — answering resumes the same turn in place — and its message stays mounted wherever the
// transcript scrolls, so what the user did in it is never lost. It stays while its answer travels
// (inert), so an answer that fails leaves every draft as it was; answers are held to the server's
// size limit before they are sent. The card takes focus when it appears — unless the user is busy
// elsewhere on the page, or in the composer, where words answer an approval as well — and hands it
// back to the composer when it goes.

import type { InteractionAnswer, PendingInteraction } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import type { InteractionCardProps, InteractionRenderer, ToolPartView } from "./context";

import { Badge, Button, Checkbox, Group, Radio, Stack, Text, TextInput } from "@mantine/core";
import { useEffect, useRef, useState } from "react";

import { RenderBoundary } from "./boundary";
import {
  useAssistant,
  useAssistantLocale,
  useAssistantSelector,
  useAssistantUi,
  useComposerFocus
} from "./context";
import { IconCheck } from "./icons";
import { useToolDetail } from "./tool-detail";
import { ToolIcon, ToolSubject, useToolLabel } from "./tool-words";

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
export function answerBytes(answer: InteractionAnswer): number {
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

// What a card is about, and that it waits.
function CardHead({
  name,
  state,
  children
}: { name: string; state: string; children: ReactNode }) {
  return (
    <div className="drawboy-card-head">
      <span className="drawboy-card-icon"><ToolIcon name={name} /></span>
      <span className="drawboy-card-title">{children}</span>
      <span className="drawboy-card-state">{state}</span>
    </div>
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
    <Stack className="drawboy-card drawboy-raised" gap="sm">
      <CardHead name={pending.name} state={locale.interactionWaiting.question}>
        <span className="drawboy-call-label">{locale.questionTitle}</span>
      </CardHead>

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

export function ApprovalCard({
  pending,
  answering,
  answer
}: CardProps) {
  const locale = useAssistantLocale();
  const { tools } = useAssistantUi();
  const label = useToolLabel(pending.name, pending.payload);
  // The arguments the call would run with, which the card asks about.
  const asked: ToolPartView = {
    tool_call_id: pending.toolCallId,
    name: pending.name,
    input: pending.payload,
    state: "approval_requested",
    asked: "approval"
  };
  const detail = useToolDetail(asked);
  // Which verdict is on its way (its button shows the wait).
  const [verdict, setVerdict] = useState<boolean | null>(null);

  function decide(approved: boolean) {
    setVerdict(approved);
    answer({ approved });
  }

  return (
    <Stack className="drawboy-card drawboy-raised" gap="sm">
      <CardHead name={pending.name} state={locale.interactionWaiting.approval}>
        <span className="drawboy-call-label">{label}</span>

        {/* Named here only by the host: the arguments beneath say what the kit would guess. */}
        {tools[pending.name]?.subject === undefined
          ? null
          : (
              <span className="drawboy-call-subject">
                <ToolSubject input={pending.payload} name={pending.name} />
              </span>
            )}
      </CardHead>

      {detail === null ? null : <div className="drawboy-card-detail">{detail}</div>}

      <Group gap="xs" justify="flex-end">
        <Button
          disabled={answering && verdict !== false}
          loading={answering && verdict === false}
          size="xs"
          variant="default"
          onClick={() => decide(false)}
        >
          {locale.deny}
        </Button>

        <Button
          disabled={answering && verdict !== true}
          leftSection={<ToolIcon name={pending.name} />}
          loading={answering && verdict === true}
          size="xs"
          onClick={() => decide(true)}
        >
          {/* A host names the act as its own buttons do; the kit's words for a tool nobody named
              would press as a wire name. */}
          {tools[pending.name]?.label === undefined ? locale.approve : label}
        </Button>
      </Group>
    </Stack>
  );
}

// A host card, called as a component so a throw lands in the boundary around it.
function HostCard({ render, card }: { render: InteractionRenderer; card: InteractionCardProps }) {
  return render(card);
}

// Whether a card that appears may take the focus: from nothing, or from the panel it stands in —
// but never from the composer while it asks for an approval, which words typed there answer too.
function mayTakeFocus(frame: HTMLElement, kind: PendingInteraction["kind"]): boolean {
  const active = document.activeElement;

  if (active === null || active === document.body) {
    return true;
  }

  return (frame.closest(".drawboy-panel")?.contains(active) ?? false)
    && (kind !== "approval" || active.closest(".drawboy-composer") === null);
}

/**
 * The card that waits, in the place of its call. A tool's own `interaction` renderer, else the
 * host's renderer for the card's kind, replaces the default card; one that throws falls back to it.
 */
export function WaitingCard() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const { tools, interactionRenderers } = useAssistantUi();
  const pending = useAssistantSelector(state => state.pendingInteraction);
  const answering = useAssistantSelector(state => state.answering);
  const composerFocus = useComposerFocus();
  const frame = useRef<HTMLDivElement>(null);
  // Focus sat in the card when it last moved.
  const focusInside = useRef(false);
  const pendingId = pending?.id;
  const kind = pending?.kind;

  useEffect(() => {
    const node = frame.current;

    if (pendingId === undefined || kind === undefined || !node) {
      return;
    }

    // Where the reader stands is theirs: a card below never pulls them down to it.
    if (mayTakeFocus(node, kind)) {
      node.focus({ preventScroll: true });
    }
  }, [pendingId, kind]);

  // Focus that sat in the card is lost with it (a removed element blurs with no successor): it goes
  // to the composer.
  useEffect(() => () => {
    const active = document.activeElement;

    if (focusInside.current && (active === null || active === document.body)) {
      composerFocus.current?.();
    }
  }, [composerFocus]);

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
      aria-label={locale.interactionWaiting[pending.kind]}
      className="drawboy-card-frame"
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
