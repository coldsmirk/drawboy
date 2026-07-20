// Incremental parsing of the chat endpoint's data-only SSE stream.

/**
 * Incremental parser for data-only SSE frames. Feed decoded text chunks with {@link push};
 * complete `data:` payloads come back in order, a partial trailing frame stays buffered — an
 * event split across network chunks is the normal case, not an edge case.
 */
export class SseDataParser {
  private pending = "";

  push(chunk: string): string[] {
    this.pending += chunk;
    const payloads: string[] = [];

    // A frame ends at a blank line; both LF and CRLF separators occur in the wild.
    for (;;) {
      const match = /\r?\n\r?\n/.exec(this.pending);

      if (!match) {
        break;
      }

      const frame = this.pending.slice(0, match.index);

      this.pending = this.pending.slice(match.index + match[0].length);

      const data = frame
        .split(/\r?\n/)
        .filter(line => line.startsWith("data:"))
        .map(line => line.slice(5).replace(/^ /, ""))
        .join("\n");

      if (data) {
        payloads.push(data);
      }
    }

    return payloads;
  }
}
