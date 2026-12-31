// The way images come into the draft — picked, pasted, dropped — held to what the model reads and
// the server takes.

import type { ChatAttachment } from "@coldsmirk/drawboy-core";

import { currentModel, messageObstacle } from "@coldsmirk/drawboy-core";
import { useState } from "react";

import { useAssistant, useAssistantLocale, useAssistantSelector } from "../context";
import { fileToImageAttachment } from "../image";
import { obstacleWords } from "../words";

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

/**
 * Whether the images a user chose may come into the draft.
 */
export type ConfirmImages = (files: File[]) => boolean | Promise<boolean>;

export function useImageIntake(confirm: ConfirmImages | undefined): ImageIntake {
  const client = useAssistant();
  const locale = useAssistantLocale();
  const vision = useAssistantSelector(state => currentModel(state)?.vision ?? false);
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
    if (currentModel(client.getState())?.vision === false) {
      setRefusal(locale.composerHints.imagesUnsupported);

      return;
    }

    if (confirm !== undefined && !await confirm(files)) {
      return;
    }

    const read = await Promise.allSettled(files.map(file => fileToImageAttachment(file)));
    const images = read.filter(result => result.status === "fulfilled").map(result => result.value);
    const { taken, why } = admitted(images);

    setRefusal(images.length < files.length ? locale.composerHints.imageUnreadable : why);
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
