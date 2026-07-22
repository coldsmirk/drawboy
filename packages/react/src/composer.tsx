// The composer: one framed vessel — attachment chips, the input, and a toolbar (attach /
// gauge / model chip / send-or-stop). Preserves heddle's proven input behaviors: Enter sends
// with the WebKit-safe IME guard, image-only pastes intercept, file drags claim the drop (an
// unclaimed drop would navigate the SPA away), and a rejected send restores the draft merged
// AHEAD of anything typed meanwhile.

import type { ChangeEvent, ClipboardEvent, DragEvent, KeyboardEvent, ReactNode } from "react";

import type { ImageAttachment } from "./image";

import { ActionIcon, CloseButton, Group, Stack, Text, Textarea, Tooltip } from "@mantine/core";
import { nanoid } from "nanoid";
import { useRef, useState } from "react";

import { useAssistant, useAssistantLocale, useAssistantState } from "./context";
import { IconArrowUp, IconPhoto, IconStop } from "./icons";
import {
  extractImageFiles,
  fileToImageAttachment,
  isFileDrag,
  splitDataUrl,
  SUPPORTED_IMAGE_TYPES
} from "./image";

interface PendingImage extends ImageAttachment {
  id: string;
}

export interface ComposerProps {
  /**
   * Whether the configured model accepts images (the status probe's `vision`).
   */
  supportsVision?: boolean;
  /**
   * The host's per-turn context payload, captured at send time.
   */
  getContext?: () => unknown;
  /**
   * Extra toolbar content (the context gauge, the model chip, a context toggle).
   */
  toolbar?: ReactNode;
}

export function Composer({
  supportsVision = false,
  getContext,
  toolbar
}: ComposerProps) {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const {
    status,
    loadingSession,
    compacting,
    compactingSession,
    sessionId
  } = useAssistantState();
  const [draft, setDraft] = useState("");
  const [pendingImages, setPendingImages] = useState<PendingImage[]>([]);
  const [dragDepth, setDragDepth] = useState(0);
  const fileInput = useRef<HTMLInputElement>(null);
  // WebKit fires `compositionend` BEFORE the confirming keydown, so `isComposing` alone misses
  // it: an Enter arriving right after a composition ended is the IME confirm, not a send.
  const compositionEndedAt = useRef(0);
  const streaming = status === "streaming";
  // This session's manual compaction holds its server-side turn lease for the whole round trip
  // (session-keyed, so it survives view switches) — a send during it would 409.
  const compactionHoldsLease = compactingSession !== null && compactingSession === sessionId;
  const blocked = streaming || loadingSession || compacting || compactionHoldsLease;

  async function addImageFiles(files: File[]) {
    if (!supportsVision || files.length === 0) {
      return;
    }

    const encoded = await Promise.all(files.map(file => fileToImageAttachment(file)));

    setPendingImages(current => [
      ...current,
      ...encoded.map(attachment => {
        return { ...attachment, id: nanoid() };
      })
    ]);
  }

  function submit(text: string, images: PendingImage[]) {
    const attachments = images
      .map(image => splitDataUrl(image.dataUrl))
      .filter(attachment => attachment !== null);

    void client
      .send(text, {
        attachments,
        attachmentPreviews: images.map(image => image.dataUrl),
        context: getContext?.()
      })
      .then(resolution => {
        if (resolution !== "rolled_back") {
          return;
        }

        // The turn provably never landed (the client rolled the optimistic messages back):
        // restore the failed submission as ONE unit, merged AHEAD of anything typed or
        // attached meanwhile — an either-or would silently drop the failed text under a newer
        // draft, or pair the failed images with unrelated text.
        if (text) {
          setDraft(current => current ? `${text}\n${current}` : text);
        }

        if (images.length > 0) {
          setPendingImages(current => [...images, ...current]);
        }
      });
  }

  function handleSend() {
    const text = draft.trim();

    // Guard before clearing: a draft must never be swallowed while a send cannot start.
    if ((text === "" && pendingImages.length === 0) || blocked) {
      return;
    }

    const images = pendingImages;

    setDraft("");
    setPendingImages([]);
    submit(text, images);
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
      {dragDepth > 0 && supportsVision
        ? (
            <div className="drawboy-drop-veil">
              <Group gap="xs">
                <IconPhoto size={20} />

                <Text fw={500} size="sm">
                  {locale.attachImage}
                </Text>
              </Group>
            </div>
          )
        : null}

      <Stack className="drawboy-composer" gap="xs">
        <div className="drawboy-composer-frame">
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
                        onClick={() => setPendingImages(current => current.filter(entry => entry.id !== image.id))}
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
            autosize
            classNames={{ input: "drawboy-composer-input" }}
            maxRows={6}
            minRows={1}
            value={draft}
            variant="unstyled"
            placeholder={supportsVision
              ? locale.composerPlaceholderWithImages
              : locale.composerPlaceholder}
            onChange={event => setDraft(event.currentTarget.value)}
            onCompositionEnd={event => {
              compositionEndedAt.current = event.timeStamp;
            }}
            onKeyDown={handleKeyDown}
            onPaste={handlePaste}
          />

          <Group className="drawboy-composer-toolbar" gap={6} justify="space-between" wrap="nowrap">
            <Group className="drawboy-composer-tools" gap={6} wrap="nowrap">
              {supportsVision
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

            {streaming
              ? (
                  <Tooltip label={locale.stop}>
                    <ActionIcon
                      aria-label={locale.stop}
                      color="red"
                      radius="xl"
                      size="lg"
                      variant="light"
                      onClick={() => client.cancel()}
                    >
                      <IconStop size={16} />
                    </ActionIcon>
                  </Tooltip>
                )
              : (
                  <Tooltip label={locale.send}>
                    <ActionIcon
                      aria-label={locale.send}
                      disabled={(draft.trim() === "" && pendingImages.length === 0) || blocked}
                      radius="xl"
                      size="lg"
                      variant="filled"
                      onClick={handleSend}
                    >
                      <IconArrowUp size={18} />
                    </ActionIcon>
                  </Tooltip>
                )}
          </Group>
        </div>
      </Stack>
    </div>
  );
}
