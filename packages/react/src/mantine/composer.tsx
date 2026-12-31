// The composer: one framed vessel — queued messages, attachment chips, the input, and a toolbar
// (attach / host tools / stop / send). It is a view of the client's draft: what a stop withdrew, a
// send that never landed, words a host put there are all in it, and Enter is the client's
// `submitDraft` — which queues behind a running reply and, while an approval waits, declines it with
// the words. What the client would not send (`draftObstacle`) is said beneath the box as it is written.

import type { DataAttributes, TextareaProps } from "@mantine/core";
import type { ClipboardEvent, CompositionEvent, KeyboardEvent, ReactNode } from "react";

import type { ConfirmImages, ImageIntake } from "./image-intake";

import { attachmentDataUrl, canSend, draftObstacle, waitingApproval } from "@coldsmirk/drawboy-core";
import { ActionIcon, CloseButton, Group, Stack, Text, Textarea, Tooltip } from "@mantine/core";
import clsx from "clsx";
import { useEffect, useRef, useState } from "react";

import { useComposerFocus } from "../composer-focus";
import { useAssistant, useAssistantLocale, useAssistantSelector, useSubmitDraft } from "../context";
import { IconArrowUp, IconClock, IconPhoto, IconStop } from "../icons";
import { extractImageFiles, isFileDrag, SUPPORTED_IMAGE_TYPES } from "../image";
import { obstacleWords } from "../words";
import { useImageIntake } from "./image-intake";

/**
 * How soon after a composition ends an Enter is still the one that ended it (ms).
 */
const COMPOSITION_GRACE_MS = 100;

export type ComposerPart = "frame" | "hint" | "input" | "queue" | "root" | "toolbar";

export interface ComposerProps {
  /**
   * What the empty box says (by default the locale's words). While an approval waits it says
   * instead that words answer it.
   */
  placeholder?: string;
  /**
   * What stands in the toolbar beside the image button (the model picker, the context gauge, a
   * control of the host's).
   */
  toolbar?: ReactNode;
  /**
   * The input's own props, `data-*` among them (`data-autofocus`, which a dialog's focus trap looks
   * for). A handler of the host's runs first, and one that prevents the event's
   * default keeps the composer's from running (a menu that takes Enter).
   */
  textareaProps?: Omit<TextareaProps, "classNames" | "defaultValue" | "disabled" | "onChange" | "placeholder" | "ref" | "value"> & DataAttributes;
  /**
   * Asked as images are about to come into the draft, whichever way they come — picked, pasted or
   * dropped — and before any is read: they come in where it answers `true`. For a host that tells its
   * user, or asks them, where an image goes.
   */
  confirmImages?: ConfirmImages;
  classNames?: Partial<Record<ComposerPart, string>>;
}

interface Submission {
  /**
   * The words would answer the approval that waits.
   */
  answers: boolean;
  empty: boolean;
  possible: boolean;
  /**
   * Why the draft cannot go as it stands.
   */
  obstacle: string | null;
}

// What Enter would do with the draft as it stands.
function useSubmission(): Submission {
  const locale = useAssistantLocale();
  const empty = useAssistantSelector(({ draft }) => draft.text.trim() === "" && draft.attachments.length === 0);
  // Images cannot go with the words of a denial: a message with any waits for the turn to end.
  const answers = useAssistantSelector(state => state.draft.attachments.length === 0 && waitingApproval(state) !== null);
  const open = useAssistantSelector(canSend);
  const obstacle = useAssistantSelector(state => {
    const met = draftObstacle(state);

    return met && obstacleWords(met, locale);
  });

  return {
    answers,
    empty,
    possible: open && !empty && obstacle === null,
    obstacle
  };
}

function Queue({ className }: { className: string | undefined }) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const queue = useAssistantSelector(state => state.queue);

  return queue.length === 0
    ? null
    : (
        <Stack className={clsx("drawboy-queue", className)} gap={2}>
          {queue.map(message => (
            <Group key={message.id} className="drawboy-queued" gap={6} wrap="nowrap">
              <IconClock className="drawboy-tone-muted" size={13} />

              <Text c="dimmed" className="drawboy-queued-text" size="xs">
                {message.text === "" ? locale.queuedLabel : message.text}
              </Text>

              <CloseButton aria-label={locale.removeQueued} size="xs" onClick={() => client.dequeue(message.id)} />
            </Group>
          ))}
        </Stack>
      );
}

function DraftImages() {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const attachments = useAssistantSelector(state => state.draft.attachments);

  return attachments.length === 0
    ? null
    : (
        <Group className="drawboy-composer-chips" gap="xs">
          {attachments.map((attachment, index) => (
            <div key={index} className="drawboy-chip">
              <img alt="" className="drawboy-chip-image" src={attachmentDataUrl(attachment)} />

              <CloseButton
                aria-label={locale.removeImage}
                className="drawboy-chip-remove"
                size="xs"
                onClick={() => client.setDraft(draft => {
                  return { ...draft, attachments: draft.attachments.filter(each => each !== attachment) };
                })}
              />
            </div>
          ))}
        </Group>
      );
}

function AttachButton({ intake }: { intake: ImageIntake }) {
  const locale = useAssistantLocale();
  const picker = useRef<HTMLInputElement>(null);

  return (
    <>
      <input
        ref={picker}
        hidden
        multiple
        accept={SUPPORTED_IMAGE_TYPES.join(",")}
        type="file"
        onChange={event => {
          const files = [...event.currentTarget.files ?? []];

          event.currentTarget.value = "";
          void intake.add(files);
        }}
      />

      {intake.vision
        ? (
            <Tooltip label={locale.attachImage}>
              <ActionIcon aria-label={locale.attachImage} size="sm" variant="subtle" onClick={() => picker.current?.click()}>
                <IconPhoto size={16} />
              </ActionIcon>
            </Tooltip>
          )
        : null}
    </>
  );
}

function SendButtons({ submission, onSend }: { submission: Submission; onSend: () => void }) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const live = useAssistantSelector(state => state.status !== "idle");
  const cancelling = useAssistantSelector(state => state.cancelling);
  const sendLabel = submission.answers ? locale.sendAnswer : live ? locale.queueSend : locale.send;

  return (
    <Group gap={6} wrap="nowrap">
      {live
        ? (
            <Tooltip label={cancelling ? locale.stopping : locale.stop}>
              <ActionIcon
                aria-label={locale.stop}
                className="drawboy-stop"
                loading={cancelling}
                radius="md"
                size={32}
                variant="transparent"
                onClick={() => {
                  void client.cancel();
                }}
              >
                <IconStop size={14} />
              </ActionIcon>
            </Tooltip>
          )
        : null}

      {!live || !submission.empty
        ? (
            <Tooltip label={sendLabel}>
              <ActionIcon
                aria-label={sendLabel}
                disabled={!submission.possible}
                radius="md"
                size={32}
                variant="filled"
                onClick={onSend}
              >
                <IconArrowUp size={18} />
              </ActionIcon>
            </Tooltip>
          )
        : null}
    </Group>
  );
}

interface InputProps extends Pick<ComposerProps, "placeholder" | "textareaProps"> {
  className: string | undefined;
  answers: boolean;
  intake: ImageIntake;
  onSend: () => void;
}

function Input({
  placeholder,
  textareaProps,
  className,
  answers,
  intake,
  onSend
}: InputProps) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const composerFocus = useComposerFocus();
  const text = useAssistantSelector(state => state.draft.text);
  // The server said the assistant is off: nothing sent now would be answered.
  const off = useAssistantSelector(state => state.assistant?.enabled === false);
  const textarea = useRef<HTMLTextAreaElement>(null);
  // WebKit fires `compositionend` BEFORE the confirming keydown, so `isComposing` alone misses
  // it: an Enter arriving right after a composition ended is the IME confirm, not a send.
  const compositionEndedAt = useRef(-COMPOSITION_GRACE_MS);

  useEffect(() => composerFocus.stand(() => textarea.current?.focus()), [composerFocus]);

  function handleCompositionEnd(event: CompositionEvent<HTMLTextAreaElement>) {
    compositionEndedAt.current = event.timeStamp;
    textareaProps?.onCompositionEnd?.(event);
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    textareaProps?.onKeyDown?.(event);

    // Enter sends; Shift+Enter breaks the line, and one that confirms a composition does neither.
    const confirms = event.nativeEvent.isComposing || event.timeStamp - compositionEndedAt.current < COMPOSITION_GRACE_MS;

    if (event.defaultPrevented || event.key !== "Enter" || event.shiftKey || confirms) {
      return;
    }

    event.preventDefault();
    onSend();
  }

  function handlePaste(event: ClipboardEvent<HTMLTextAreaElement>) {
    textareaProps?.onPaste?.(event);

    const files = extractImageFiles(event.clipboardData);

    // Only intercept image-only pastes; mixed text falls through to the normal paste.
    if (!event.defaultPrevented && files.length > 0 && !event.clipboardData.getData("text")) {
      event.preventDefault();
      void intake.add(files);
    }
  }

  const invitation = answers ? locale.composerPlaceholderApproval : placeholder ?? locale.composerPlaceholder;

  return (
    <Textarea
      autosize
      maxRows={6}
      minRows={1}
      variant="unstyled"
      {...textareaProps}
      ref={textarea}
      classNames={{ input: clsx("drawboy-composer-input", className) }}
      disabled={off}
      placeholder={off ? locale.composerPlaceholderOff : invitation}
      value={text}
      onChange={event => {
        const { value } = event.currentTarget;

        intake.dismissRefusal();
        client.setDraft(draft => {
          return { ...draft, text: value };
        });
      }}
      onCompositionEnd={handleCompositionEnd}
      onKeyDown={handleKeyDown}
      onPaste={handlePaste}
    />
  );
}

// The composer's whole area takes the files dropped on it. A drop is always claimed: dragging over
// it accepted the files, and one nobody claims has the browser NAVIGATE to the file — unmounting the
// application and every unsaved edit in it.
function DropZone({
  intake,
  className,
  children
}: { intake: ImageIntake; className: string | undefined; children: ReactNode }) {
  const locale = useAssistantLocale();
  const [depth, setDepth] = useState(0);

  return (
    <div
      className={clsx("drawboy-composer-zone", className)}
      onDragEnter={event => {
        if (!isFileDrag(event.dataTransfer)) {
          return;
        }

        event.preventDefault();
        setDepth(current => current + 1);
      }}
      onDragLeave={() => setDepth(current => Math.max(0, current - 1))}
      onDragOver={event => {
        if (isFileDrag(event.dataTransfer)) {
          event.preventDefault();
        }
      }}
      onDrop={event => {
        event.preventDefault();
        setDepth(0);
        void intake.add(extractImageFiles(event.dataTransfer));
      }}
    >
      {depth > 0
        ? (
            <div className="drawboy-drop-veil">
              <Group gap="xs">
                <IconPhoto size={20} />

                <Text fw={500} size="sm">
                  {intake.vision ? locale.attachImage : locale.composerHints.imagesUnsupported}
                </Text>
              </Group>
            </div>
          )
        : null}

      {children}
    </div>
  );
}

export function Composer({
  placeholder,
  toolbar,
  textareaProps,
  confirmImages,
  classNames
}: ComposerProps) {
  const submitDraft = useSubmitDraft();
  const intake = useImageIntake(confirmImages);
  const submission = useSubmission();
  const hint = submission.obstacle ?? intake.refusal;

  function send() {
    if (!submission.possible) {
      return;
    }

    intake.dismissRefusal();
    void submitDraft();
  }

  return (
    <DropZone className={classNames?.root} intake={intake}>
      <Stack className="drawboy-composer" gap={4}>
        <div className={clsx("drawboy-composer-frame", classNames?.frame)}>
          <Queue className={classNames?.queue} />
          <DraftImages />

          <Input
            answers={submission.answers}
            className={classNames?.input}
            intake={intake}
            placeholder={placeholder}
            textareaProps={textareaProps}
            onSend={send}
          />

          <Group className={clsx("drawboy-composer-toolbar", classNames?.toolbar)} gap={6} justify="space-between" wrap="nowrap">
            <Group className="drawboy-composer-tools" gap={6} wrap="nowrap">
              <AttachButton intake={intake} />
              {toolbar}
            </Group>

            <SendButtons submission={submission} onSend={send} />
          </Group>
        </div>

        {hint === null
          ? null
          : (
              <Text c="dimmed" className={clsx("drawboy-composer-hint", classNames?.hint)} role="status" size="xs">
                {hint}
              </Text>
            )}
      </Stack>
    </DropZone>
  );
}
