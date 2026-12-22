// The view's hold on the server's turns, which a change of view drops.

/**
 * The running turn's handle.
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
   * The user stopped the send before the server started it: the cancel waits for `turn_start`.
   */
  cancelled: boolean;
  /**
   * Drops the request when `turn_start` keeps the cancel waiting too long.
   */
  grace?: ReturnType<typeof setTimeout>;
}

export interface View {
  /**
   * Bumped by every view change, so late async results can tell they belong to a view that is
   * gone.
   */
  generation: number;
  /**
   * The turn the view streams.
   */
  running: RunningTurn | null;
  /**
   * The turn the view watches run without its stream, by the message that started it (what a stop
   * names).
   */
  observed: string | null;
  /**
   * Tear down the running turn for a view change: the server commits what it had.
   */
  leave: () => void;
}

export function createView(): View {
  const view: View = {
    generation: 0,
    running: null,
    observed: null,

    leave: () => {
      view.generation += 1;
      view.running?.controller.abort();
      view.running = null;
      view.observed = null;
    }
  };

  return view;
}
