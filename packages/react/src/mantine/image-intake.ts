// The way images come into the draft — picked, pasted, dropped — held to what the model reads and
// the server takes.

import type { AssistantClientState, ChatAttachment } from "@coldsmirk/drawboy-core";

import type { AssistantLocale } from "../locales";

import { currentModel, messageObstacle } from "@coldsmirk/drawboy-core";
import { useState } from "react";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "../context";
import { fileToImageAttachment } from "../image";
import { obstacleWords } from "../words";

export interface ImageIntake {
  /**
   * Images can go with the next message: its model reads them, and the assistant takes them.
   */
  offered: boolean;
  /**
   * Why no image can, whatever it is; `null` where one can, or nothing is known yet.
   */
  closed: string | null;
  /**
   * Why the latest files did not all come in; `null` where they did.
   */
  refusal: string | null;
  add: (files: File[]) => Promise<void>;
  dismissRefusal: () => void;
}

// Why no image may come in at all, in the reader's words: the model's reason before the assistant's, which
// another model would not change.
function closedWords(state: AssistantClientState, { composerHints }: AssistantLocale): string | null {
  if (currentModel(state)?.vision === false) {
    return composerHints.imagesUnsupported;
  }

  return state.assistant?.limits.max_attachments === 0 ? composerHints.tooManyImages(0) : null;
}

/**
 * Whether the images a user chose may come into the draft.
 */
export type ConfirmImages = (files: File[]) => boolean | Promise<boolean>;

export function useImageIntake(confirm: ConfirmImages | undefined): ImageIntake {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const closed = useAssistantSelector(state => closedWords(state, locale));
  const known = useAssistantSelector(state => currentModel(state) !== null);
  const [refusal, setRefusal] = useState<string | null>(null);

  // What of `images` can go with those the draft holds, and why not the rest. Judged by the state as
  // it is now: another intake may have added to the draft while these were read.
  function admitted(images: ChatAttachment[]): { taken: ChatAttachment[]; why: string | null } {
    const state = client.getState();
    const taken: ChatAttachment[] = [];
    let why: string | null = null;

    for (const image of images) {
      const obstacle = messageObstacle(state, { text: "", attachments: [...state.draft.attachments, ...taken, image] });

      if (obstacle === null) {
        taken.push(image);
      } else {
        why ??= obstacleWords(obstacle, locale);
      }
    }

    return { taken, why };
  }

  async function add(files: File[]): Promise<void> {
    if (files.length === 0) {
      return;
    }

    // Known before a file is read; what is not known yet is judged as the draft is sent.
    const why = closedWords(client.getState(), locale);

    if (why !== null) {
      setRefusal(why);

      return;
    }

    if (confirm !== undefined && !await confirm(files)) {
      return;
    }

    const read = await Promise.allSettled(files.map(file => fileToImageAttachment(file)));
    const images = read.filter(result => result.status === "fulfilled").map(result => result.value);
    const { taken, why: left } = admitted(images);

    setRefusal(images.length < files.length ? locale.composerHints.imageUnreadable : left);
    client.setDraft(draft => {
      return { ...draft, attachments: [...draft.attachments, ...taken] };
    });
  }

  return {
    offered: known && closed === null,
    closed,
    refusal,
    add,
    dismissRefusal: () => setRefusal(null)
  };
}
