// The pauses between one reader's reads of a turn it has no stream of.

/**
 * The longest pause between two reads.
 */
const MAX_PAUSE_MS = 8000;

export interface Pace {
  /**
   * The next pause, twice as long as the one before. It ends early where `signal` aborts.
   */
  wait: () => Promise<void>;
  /**
   * Read now, and at the first pace again: what is waited for is near.
   */
  hurry: () => void;
}

export function createPace(first: number, signal?: AbortSignal): Pace {
  let next = first;
  let end: (() => void) | null = null;

  return {
    wait: () => new Promise(resolve => {
      let timer: ReturnType<typeof setTimeout> | undefined;

      const done = (): void => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", done);
        end = null;
        resolve();
      };

      timer = setTimeout(done, next);
      next = Math.min(next * 2, MAX_PAUSE_MS);
      end = done;

      if (signal?.aborted) {
        done();
      } else {
        signal?.addEventListener("abort", done);
      }
    }),

    hurry: () => {
      next = first;
      end?.();
    }
  };
}
