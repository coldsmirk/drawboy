// Escape stays with the kit. A panel docked beside a page is not modal: the host's own dialogs
// may stay open while the user consults the assistant about them, and Mantine closes every open
// dialog on an Escape that reaches the window unless the key's target carries Mantine's handled
// mark (`data-mantine-stop-propagation`, which its own menus and comboboxes set). So whatever
// takes focus inside the kit carries the mark — the panel's own controls, and through React's
// tree the dropdowns and dialogs it renders at the document's root — and the kit's dialogs,
// marked like the rest, close on their own Escape.

import type { FocusEvent, KeyboardEvent } from "react";

const HANDLED_MARK = "data-mantine-stop-propagation";

/**
 * Marks the element that took focus: an Escape pressed there is the kit's own.
 */
export function keepEscape(event: FocusEvent): void {
  if (event.target instanceof Element) {
    event.target.setAttribute(HANDLED_MARK, "true");
  }
}

/**
 * Props for a dialog of the kit: it closes on its own Escape — and only it, whatever dialog of
 * the host lies beneath.
 */
export function dialogEscape(onClose: () => void) {
  return {
    closeOnEscape: false,
    onFocus: keepEscape,
    onKeyDown: (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.nativeEvent.isComposing) {
        return;
      }

      event.stopPropagation();
      onClose();
    }
  };
}
