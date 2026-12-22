// A waiting card as the transcript meets it: which message holds it, whether any of it is on view
// — observed, since the transcript grows, scrolls, hides and shows again without a word to it — and
// how one that appears is brought to its top.

import type { AssistantClientState, Interaction } from "@coldsmirk/drawboy-core";
import type { Virtualizer } from "@tanstack/react-virtual";
import type { RefObject } from "react";

import { createContext, use, useCallback, useEffect, useState } from "react";

import { useAssistantSelector } from "./context";

/**
 * What stays of the transcript above a card brought to its top (px).
 */
const CARD_HEADROOM = 12;

/**
 * The frames a card is held at its top for, while the messages above it take their measured sizes.
 */
const AIMING_FRAMES = 8;

/**
 * Where a waiting card reports the element it stands in; `null` as it goes.
 */
export type ReportCardFrame = (frame: HTMLElement | null) => void;

/**
 * A transcript that follows its waiting card takes its frame here; a card drawn on its own
 * reports to nobody.
 */
export const WaitingCardFrameContext = createContext<ReportCardFrame>(() => undefined);
WaitingCardFrameContext.displayName = "AssistantWaitingCardFrameContext";

export function useWaitingCardFrame(): ReportCardFrame {
  return use(WaitingCardFrameContext);
}

/**
 * The index of the message whose card waits.
 */
export function waitingAt({ messages, pendingInteraction }: AssistantClientState): number | null {
  if (pendingInteraction === null) {
    return null;
  }

  const at = messages.findLastIndex(message => message.role === "assistant"
    && message.parts.some(part => part.type === "tool" && part.tool_call_id === pendingInteraction.tool_call_id));

  return at === -1 ? null : at;
}

/**
 * Whether any of `card` is on view in `viewport`, as the browser observes it. Until it first says,
 * a card is taken to be.
 */
function useOnView(viewport: RefObject<HTMLElement | null>, card: HTMLElement | null): boolean {
  const [away, setAway] = useState<HTMLElement | null>(null);

  useEffect(() => {
    if (card === null) {
      return;
    }

    const observer = new IntersectionObserver(entries => {
      setAway(entries.at(-1)?.isIntersecting === false ? card : null);
    }, { root: viewport.current });

    observer.observe(card);

    return () => observer.disconnect();
  }, [viewport, card]);

  return card === null || away !== card;
}

export interface WaitingCardView {
  kind: Interaction["kind"] | null;
  /**
   * The card waits where the reader does not see it.
   */
  outOfView: boolean;
  report: ReportCardFrame;
  /**
   * Give the card the focus: the way to it is the way to answer it.
   */
  focus: () => void;
}

/**
 * The transcript's waiting card. One that appears while the reader follows the transcript is read
 * from its top: one taller than the viewport, which following would show the end of, is brought to
 * it — again each frame while the messages around it are still being measured.
 */
export function useWaitingCardView(
  viewport: RefObject<HTMLElement | null>,
  virtualizer: Virtualizer<HTMLDivElement, HTMLDivElement>,
  following: RefObject<boolean>
): WaitingCardView {
  const kind = useAssistantSelector(state => state.pendingInteraction?.interaction.kind ?? null);
  const [card, setCard] = useState<HTMLElement | null>(null);
  const onView = useOnView(viewport, card);

  useEffect(() => {
    if (card === null) {
      return;
    }

    let frames = 0;
    let frame = requestAnimationFrame(aim);

    function aim(): void {
      const scroller = viewport.current;

      if (!scroller || !card || (frames === 0 && !following.current) || card.offsetHeight <= scroller.clientHeight || frames === AIMING_FRAMES) {
        return;
      }

      const off = card.getBoundingClientRect().top - scroller.getBoundingClientRect().top - CARD_HEADROOM;

      // Through the virtualizer, which would else take a scroll it did not make for the end moving,
      // and follow it.
      if (Math.abs(off) > 1) {
        virtualizer.scrollToOffset(scroller.scrollTop + off);
      }

      frames += 1;
      frame = requestAnimationFrame(aim);
    }

    return () => cancelAnimationFrame(frame);
  }, [card, viewport, virtualizer, following]);

  return {
    kind,
    outOfView: kind !== null && !onView,
    report: setCard,
    focus: useCallback(() => card?.focus({ preventScroll: true }), [card])
  };
}
