// The view's hold on the server's turns, which a change of view drops.

import type { Pace } from "./pace";

/**
 * The turn the view streams.
 */
export interface RunningTurn {
  controller: AbortController;
  sessionId: string;
  /**
   * The send's id: the turn's name in a cancel.
   */
  messageId: string;
  /**
   * The server started the turn (`turn_start` arrived).
   */
  started: boolean;
  /**
   * How far a stop of the turn has come: none asked, asked and not taken yet, or taken by the
   * server.
   */
  stop: "none" | "asked" | "taken";
  /**
   * Drops the request where the server takes no stop of it for too long.
   */
  grace?: ReturnType<typeof setTimeout>;
  /**
   * The server started the turn: the message it answers has landed.
   */
  landed: () => void;
}

export interface View {
  /**
   * Aborts as this view is left, so what was begun for it — a read, a pause, a request — ends with
   * it, and late results can tell they belong to a view that is gone. The next view has another.
   */
  signal: AbortSignal;
  /**
   * The turn the view streams.
   */
  running: RunningTurn | null;
  /**
   * The turn the view watches run without its stream, by the message that started it (what a stop
   * names), and the pace it is read at.
   */
  observed: string | null;
  pace: Pace | null;
  /**
   * The turn the view watches from here on; `null`: none.
   */
  observe: (messageId: string | null) => void;
  /**
   * Leave the view: the server commits what its running turn had.
   */
  leave: () => void;
}

export function createView(): View {
  let life = new AbortController();

  const view: View = {
    signal: life.signal,
    running: null,
    observed: null,
    pace: null,

    observe: messageId => {
      view.observed = messageId;
    },

    leave: () => {
      const { running } = view;
      const left = life;

      life = new AbortController();
      view.signal = life.signal;
      view.running = null;
      view.observed = null;
      view.pace = null;
      left.abort();
      running?.controller.abort();
    }
  };

  return view;
}
