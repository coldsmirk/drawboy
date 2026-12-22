// The way images come into the draft — picked, pasted, dropped — held to what the model reads and
// the server takes.

import type { ChatAttachment } from "@coldsmirk/drawboy-core";

import { currentModel } from "@coldsmirk/drawboy-core";
import { useState } from "react";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "../context";
import { attachmentBytes, fileToImageAttachment } from "../image";

function megabytes(bytes: number): string {
  return (bytes / (1024 * 1024)).toFixed(1).replace(/\.0$/, "");
}

export interface ImageIntake {
  /**
   * The model the next message goes to reads images.
   */
  vision: boolean;
  /**
   * Why the latest files did not all come in; `null` where they did.
   */
  refusal: string | null;
  add: (files: File[]) => Promise<void>;
  dismissRefusal: () => void;
}

export function useImageIntake(): ImageIntake {
  const client = useAssistant();
  const { composerHints: hints } = useAssistantLocale();
  const vision = useAssistantSelector(state => currentModel(state)?.vision ?? false);
  const limits = useAssistantSelector(state => state.assistant?.limits ?? null);
  const [refusal, setRefusal] = useState<string | null>(null);

  // What of `images` the server takes beside those the draft holds already, and why not the rest.
  function admitted(images: ChatAttachment[], held: number): { taken: ChatAttachment[]; why: string | null } {
    if (limits === null) {
      return { taken: images, why: null };
    }

    const fitting = images.filter(image => attachmentBytes(image) <= limits.max_attachment_bytes);
    const taken = fitting.slice(0, Math.max(0, limits.max_attachments - held));

    if (fitting.length < images.length) {
      return { taken, why: hints.imageTooLarge(megabytes(limits.max_attachment_bytes)) };
    }

    return { taken, why: taken.length < fitting.length ? hints.tooManyImages(limits.max_attachments) : null };
  }

  async function add(files: File[]): Promise<void> {
    if (files.length === 0) {
      return;
    }

    if (!vision) {
      setRefusal(hints.imagesUnsupported);

      return;
    }

    const read = await Promise.allSettled(files.map(file => fileToImageAttachment(file)));
    const images = read.filter(result => result.status === "fulfilled").map(result => result.value);
    // Counted against the draft as it is now: another intake may have added to it meanwhile.
    const { taken, why } = admitted(images, client.getState().draft.attachments.length);

    setRefusal(images.length < files.length ? hints.imageUnreadable : why);
    client.setDraft(draft => {
      return { ...draft, attachments: [...draft.attachments, ...taken] };
    });
  }

  return {
    vision,
    refusal,
    add,
    dismissRefusal: () => setRefusal(null)
  };
}
