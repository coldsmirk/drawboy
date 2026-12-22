// A host's callback, run so that what it throws stays the host's.

// One that throws is reported — through the platform's error reporting where there is one (every
// browser), else by an asynchronous rethrow — and the client carries on.
export function isolate(callback: () => void): void {
  try {
    callback();
  } catch (error) {
    const { reportError: platform } = globalThis as { reportError?: (error: unknown) => void };

    if (platform) {
      platform(error);
    } else {
      queueMicrotask(() => {
        throw error;
      });
    }
  }
}
