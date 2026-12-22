// The composer: one framed vessel — queued messages, attachment chips, the input, and a toolbar
// (attach / host tools / stop / send). While a reply runs, sending queues the message behind
// it — but while an approval waits, words sent answer it. Whatever the client hands back — the
// queue a stop withdrew, a send that never landed, what was queued in a view that was left, words
// a host put there — goes to the draft, merged AHEAD of anything typed meanwhile. The server's
// limits (message length, image count and size, an answer's size) and the picked model's image
// input are checked before anything is sent. Preserves heddle's proven input behaviors:
// Enter sends with the WebKit-safe IME guard, image-only pastes intercept, and file drags claim
// the drop (an unclaimed drop would navigate the SPA away).

import type { ClientLimits } from "@coldsmirk/drawboy-core";
import type { ChangeEvent, ClipboardEvent, DragEvent, KeyboardEvent, ReactNode } from "react";

import type { ImageAttachment } from "./image";
import type { AssistantLocale } from "./locales";

import { answersApproval, currentModel } from "@coldsmirk/drawboy-core";
import { ActionIcon, CloseButton, Group, Stack, Text, Textarea, Tooltip } from "@mantine/core";
import { nanoid } from "nanoid";
import { useEffect, useRef, useState } from "react";

import {
  useAssistant,
  useAssistantLocale,
  useAssistantSelector,
  useComposerFocus,
  useSend
} from "./context";
import { IconArrowUp, IconClock, IconPhoto, IconStop } from "./icons";
import {
  dataUrlBytes,
  extractImageFiles,
  fileToImageAttachment,
  isFileDrag,
  splitDataUrl,
  SUPPORTED_IMAGE_TYPES
} from "./image";
import { answerBytes } from "./interaction-cards";

interface PendingImage extends ImageAttachment {
  id: string;
}

export interface ComposerProps {
  /**
   * What the empty box says (by default the locale's words). While an approval waits it says
   * instead that words answer it.
   */
  placeholder?: string;
  /**
   * Extra toolbar content (the context gauge, the model chip, a context toggle).
   */
  toolbar?: ReactNode;
}

function megabytes(bytes: number): string {
  return (bytes / (1024 * 1024)).toFixed(1).replace(/\.0$/, "");
}

function withIds(dataUrls: string[]): PendingImage[] {
  return dataUrls.map(dataUrl => {
    return { dataUrl, id: nanoid() };
  });
}

// What the server would refuse the words for: too long for a message, or for the answer they are.
function excess(text: string, answers: boolean, limits: ClientLimits, locale: AssistantLocale): string | null {
  if (answers) {
    const bytes = answerBytes({ approved: false, words: text });

    return bytes > limits.max_answer_bytes ? locale.answerTooLong(bytes, limits.max_answer_bytes) : null;
  }

  const { length } = [...text];

  return length > limits.max_message_chars ? locale.composerHints.messageTooLong(length, limits.max_message_chars) : null;
}

export function Composer({ placeholder, toolbar }: ComposerProps) {
  const client = useAssistant();
  const send = useSend();
  const locale = useAssistantLocale();
  const status = useAssistantSelector(state => state.status);
  const loadingSession = useAssistantSelector(state => state.loadingSession);
  // This session's manual compaction holds its server-side turn lease for the whole round trip
  // (session-keyed, so it survives view switches) — a send during it would be refused.
  const compactionHoldsLease = useAssistantSelector(state => state.compactingSession !== null && state.compactingSession === state.sessionId);
  const cancelling = useAssistantSelector(state => state.cancelling);
  const approvalWaits = useAssistantSelector(answersApproval);
  const queue = useAssistantSelector(state => state.queue);
  const handedBack = useAssistantSelector(state => state.handedBack);
  const vision = useAssistantSelector(state => currentModel(state)?.vision ?? false);
  // The server said the assistant is off: nothing sent now would be answered.
  const off = useAssistantSelector(state => state.assistant?.enabled === false);
  const limits = useAssistantSelector(state => state.assistant?.limits ?? null);
  const composerFocus = useComposerFocus();
  const [draft, setDraft] = useState("");
  const [pendingImages, setPendingImages] = useState<PendingImage[]>([]);
  // The images as of the latest change. Intake awaits encoding, so two intakes can overlap, and
  // each must count what the other added — render state lags; this never does.
  const images = useRef<PendingImage[]>([]);
  const [dragDepth, setDragDepth] = useState(0);
  const [hint, setHint] = useState<string | null>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  // WebKit fires `compositionend` BEFORE the confirming keydown, so `isComposing` alone misses
  // it: an Enter arriving right after a composition ended is the IME confirm, not a send.
  const compositionEndedAt = useRef(0);

  // The focus seam: a card that took focus hands it back here when it goes.
  useEffect(() => {
    composerFocus.current = () => textarea.current?.focus();

    return () => {
      composerFocus.current = null;
    };
  }, [composerFocus]);

  const live = status !== "idle";
  const text = draft.trim();
  // Images cannot go with the words of a denial: a message with any waits for the turn to end.
  const answers = approvalWaits && pendingImages.length === 0;
  const tooLong = limits === null ? null : excess(text, answers, limits, locale);
  const empty = text === "" && pendingImages.length === 0;
  // Images the picked model cannot read (it was picked after they were attached, or they came
  // back from a send): the send waits until they are removed or a model that reads them is picked.
  const imagesRefused = pendingImages.length > 0 && !vision;
  const canSend = !off && !empty && tooLong === null && !imagesRefused && !loadingSession && !compactionHoldsLease;

  function changeImages(change: (current: PendingImage[]) => PendingImage[]) {
    images.current = change(images.current);
    setPendingImages(images.current);
  }

  // What the client hands back returns to the draft as ONE unit, AHEAD of anything typed or
  // attached meanwhile — an either-or would silently drop it under a newer draft, or pair its
  // images with unrelated text.
  useEffect(() => {
    if (handedBack.length === 0) {
      return;
    }

    const messages = client.takeHandedBack();
    const restoredText = messages.map(message => message.text).filter(message => message !== "").join("\n");
    const restoredImages = withIds(messages.flatMap(message => message.options.attachmentPreviews ?? []));

    if (restoredText !== "") {
      setDraft(current => current === "" ? restoredText : `${restoredText}\n${current}`);
    }

    if (restoredImages.length > 0) {
      images.current = [...restoredImages, ...images.current];
      setPendingImages(images.current);
    }
  }, [handedBack, client]);

  async function addImageFiles(files: File[]) {
    if (files.length === 0) {
      return;
    }

    if (!vision) {
      setHint(locale.composerHints.imagesUnsupported);

      return;
    }

    const settled = await Promise.allSettled(files.map(file => fileToImageAttachment(file)));
    const encoded = settled
      .filter((result): result is PromiseFulfilledResult<ImageAttachment> => result.status === "fulfilled")
      .map(result => result.value);
    const maxBytes = limits?.max_attachment_bytes ?? Infinity;
    const fitting = encoded.filter(image => dataUrlBytes(image.dataUrl) <= maxBytes);
    const room = Math.max(0, (limits?.max_attachments ?? Infinity) - images.current.length);
    const accepted = fitting.slice(0, room);

    if (encoded.length < files.length) {
      setHint(locale.composerHints.imageUnreadable);
    } else if (fitting.length < encoded.length && limits !== null) {
      setHint(locale.composerHints.imageTooLarge(megabytes(limits.max_attachment_bytes)));
    } else if (accepted.length < fitting.length && limits !== null) {
      setHint(locale.composerHints.tooManyImages(limits.max_attachments));
    }

    changeImages(current => [...current, ...withIds(accepted.map(image => image.dataUrl))]);
  }

  function submit(submitted: string, submittedImages: PendingImage[]) {
    const attachments = submittedImages
      .map(image => splitDataUrl(image.dataUrl))
      .filter(attachment => attachment !== null);

    // A send that never lands is handed back.
    void send(submitted, { attachments, attachmentPreviews: submittedImages.map(image => image.dataUrl) });
  }

  function handleSend() {
    // Guard before clearing: a draft must never be swallowed while a send cannot start.
    if (!canSend) {
      return;
    }

    const sent = images.current;

    setDraft("");
    changeImages(() => []);
    setHint(null);
    submit(text, sent);
  }

  function stop() {
    // The messages queued behind the reply are handed back.
    void client.cancel();
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    // Enter sends; Shift+Enter breaks the line. IME composing never sends: Chromium reports
    // `isComposing` on the confirm keydown; WebKit ends the composition first, so a just-ended
    // composition (≤100ms) also swallows the Enter.
    if (event.key !== "Enter" || event.shiftKey) {
      return;
    }

    if (event.nativeEvent.isComposing || event.timeStamp - compositionEndedAt.current < 100) {
      return;
    }

    event.preventDefault();
    handleSend();
  }

  function handlePaste(event: ClipboardEvent<HTMLTextAreaElement>) {
    const files = extractImageFiles(event.clipboardData);

    // Only intercept image-only pastes; mixed text falls through to the normal paste.
    if (files.length > 0 && !event.clipboardData.getData("text")) {
      event.preventDefault();
      void addImageFiles(files);
    }
  }

  function handleFilePick(event: ChangeEvent<HTMLInputElement>) {
    const files = [...event.currentTarget.files ?? []];

    event.currentTarget.value = "";
    void addImageFiles(files);
  }

  function handleDrop(event: DragEvent<HTMLDivElement>) {
    // Always claim the drop: dragOver accepted the file drag, so an unclaimed drop would make
    // the browser NAVIGATE to the dropped file — unmounting the SPA and every unsaved edit.
    event.preventDefault();
    setDragDepth(0);
    void addImageFiles(extractImageFiles(event.dataTransfer));
  }

  const note = tooLong ?? (imagesRefused ? locale.composerHints.imagesUnsupported : hint);
  const sendLabel = answers ? locale.sendAnswer : live ? locale.queueSend : locale.send;

  return (
    <div
      className="drawboy-composer-zone"
      onDragEnter={event => {
        if (!isFileDrag(event.dataTransfer)) {
          return;
        }

        event.preventDefault();
        setDragDepth(depth => depth + 1);
      }}
      onDragLeave={() => setDragDepth(depth => Math.max(0, depth - 1))}
      onDragOver={event => {
        if (isFileDrag(event.dataTransfer)) {
          event.preventDefault();
        }
      }}
      onDrop={handleDrop}
    >
      {dragDepth > 0
        ? (
            <div className="drawboy-drop-veil">
              <Group gap="xs">
                <IconPhoto size={20} />

                <Text fw={500} size="sm">
                  {vision ? locale.attachImage : locale.composerHints.imagesUnsupported}
                </Text>
              </Group>
            </div>
          )
        : null}

      <Stack className="drawboy-composer" gap={4}>
        <div className="drawboy-composer-frame">
          {queue.length > 0
            ? (
                <Stack className="drawboy-queue" gap={2}>
                  {queue.map(message => (
                    <Group key={message.id} className="drawboy-queued" gap={6} wrap="nowrap">
                      <IconClock className="drawboy-shrink0 drawboy-tone-muted" size={13} />

                      <Text c="dimmed" className="drawboy-queued-text" size="xs">
                        {message.text === "" ? locale.queuedLabel : message.text}
                      </Text>

                      <CloseButton
                        aria-label={locale.removeQueued}
                        size="xs"
                        onClick={() => client.dequeue(message.id)}
                      />
                    </Group>
                  ))}
                </Stack>
              )
            : null}

          {pendingImages.length > 0
            ? (
                <Group className="drawboy-composer-chips" gap="xs">
                  {pendingImages.map(image => (
                    <div key={image.id} className="drawboy-chip">
                      <img alt="" className="drawboy-chip-image" src={image.dataUrl} />

                      <CloseButton
                        aria-label={locale.removeImage}
                        className="drawboy-chip-remove"
                        size="xs"
                        onClick={() => changeImages(current => current.filter(entry => entry.id !== image.id))}
                      />
                    </div>
                  ))}
                </Group>
              )
            : null}

          <input
            ref={fileInput}
            hidden
            multiple
            accept={SUPPORTED_IMAGE_TYPES.join(",")}
            type="file"
            onChange={handleFilePick}
          />

          <Textarea
            ref={textarea}
            autosize
            classNames={{ input: "drawboy-composer-input" }}
            disabled={off}
            maxRows={6}
            minRows={1}
            value={draft}
            variant="unstyled"
            placeholder={off
              ? locale.composerPlaceholderOff
              : approvalWaits
                ? locale.composerPlaceholderApproval
                : placeholder ?? locale.composerPlaceholder}
            onChange={event => {
              setDraft(event.currentTarget.value);
              setHint(null);
            }}
            onCompositionEnd={event => {
              compositionEndedAt.current = event.timeStamp;
            }}
            onKeyDown={handleKeyDown}
            onPaste={handlePaste}
          />

          <Group className="drawboy-composer-toolbar" gap={6} justify="space-between" wrap="nowrap">
            <Group className="drawboy-composer-tools" gap={6} wrap="nowrap">
              {vision
                ? (
                    <Tooltip label={locale.attachImage}>
                      <ActionIcon
                        aria-label={locale.attachImage}
                        size="sm"
                        variant="subtle"
                        onClick={() => fileInput.current?.click()}
                      >
                        <IconPhoto size={16} />
                      </ActionIcon>
                    </Tooltip>
                  )
                : null}

              {toolbar}
            </Group>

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
                        onClick={stop}
                      >
                        <IconStop size={14} />
                      </ActionIcon>
                    </Tooltip>
                  )
                : null}

              {!live || !empty
                ? (
                    <Tooltip label={sendLabel}>
                      <ActionIcon
                        aria-label={sendLabel}
                        disabled={!canSend}
                        radius="md"
                        size={32}
                        variant="filled"
                        onClick={handleSend}
                      >
                        <IconArrowUp size={18} />
                      </ActionIcon>
                    </Tooltip>
                  )
                : null}
            </Group>
          </Group>
        </div>

        {note === null
          ? null
          : (
              <Text c="dimmed" className="drawboy-composer-hint" role="status" size="xs">
                {note}
              </Text>
            )}
      </Stack>
    </div>
  );
}
