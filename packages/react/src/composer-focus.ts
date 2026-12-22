// The focus seam to the composer: where the cursor goes when a host asks for it, and when what held
// the focus — a card that was answered, a button whose turn began — leaves the page.

import type { FocusEvent } from "react";

import { createContext, use, useCallback, useEffect, useRef } from "react";

/**
 * The way to the composer that stands in the provider, if one does.
 */
export interface ComposerFocus {
  /**
   * The composer stands, `take` putting the cursor in its box. Returns its leaving.
   */
  stand: (take: () => void) => () => void;
  /**
   * Put the cursor in the box now; nothing where no composer stands.
   */
  give: () => void;
  /**
   * Put the cursor in the box, once a composer stands where none does yet.
   */
  request: () => void;
}

export function createComposerFocus(): ComposerFocus {
  let standing: (() => void) | null = null;
  let requested = false;

  return {
    stand: take => {
      standing = take;

      if (requested) {
        requested = false;
        take();
      }

      return () => {
        if (standing === take) {
          standing = null;
        }
      };
    },
    give: () => standing?.(),
    request: () => {
      requested = standing === null;
      standing?.();
    }
  };
}

export const ComposerFocusContext = createContext<ComposerFocus | null>(null);
ComposerFocusContext.displayName = "AssistantComposerFocusContext";

export function useComposerFocus(): ComposerFocus {
  const composerFocus = use(ComposerFocusContext);

  if (!composerFocus) {
    throw new Error("drawboy components must be rendered inside <AssistantProvider>");
  }

  return composerFocus;
}

/**
 * Puts the cursor in the composer's box — as a host does beside `client.fillDraft`, or where the
 * user asks for the assistant. Asked before the composer is mounted, it is done once it is.
 */
export function useFocusComposer(): () => void {
  const composerFocus = useComposerFocus();

  return useCallback(() => composerFocus.request(), [composerFocus]);
}

/**
 * For an element that may leave the page with the focus in it: a removed element blurs with no
 * successor, so the focus it held goes to the composer. Spread onto the element.
 */
export function useFocusHandedBack(): { onFocus: () => void; onBlur: (event: FocusEvent) => void } {
  const composerFocus = useComposerFocus();
  // Focus sat inside when it last moved.
  const inside = useRef(false);

  useEffect(() => () => {
    const active = document.activeElement;

    if (inside.current && (active === null || active === document.body)) {
      composerFocus.give();
    }
  }, [composerFocus]);

  return {
    onFocus: () => {
      inside.current = true;
    },
    onBlur: event => {
      // Only a move elsewhere clears it: an element removed under the focus blurs to nothing.
      if (event.relatedTarget !== null && !event.currentTarget.contains(event.relatedTarget)) {
        inside.current = false;
      }
    }
  };
}
