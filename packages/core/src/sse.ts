// Incremental parsing of the chat endpoint's data-only SSE stream.

/**
 * Incremental parser for a data-only event stream (the WHATWG `text/event-stream` format,
 * restricted to what the protocol uses). Feed decoded text chunks with {@link push}; each
 * dispatched event's data comes back in order. Lines end in LF, CR, or CRLF — a CRLF split across
 * two chunks included, and an event split across network chunks is the normal case, not an edge
 * case. Comment lines (`: keep-alive`) and the fields the protocol does not use (`event`, `id`,
 * `retry`) are ignored.
 */
export class SseDataParser {
  private text = "";
  private data: string[] = [];
  // The previous chunk ended in CR: a LF opening the next chunk completes that line break.
  private pendingCr = false;

  private acceptLine(line: string, events: string[]): void {
    if (line === "") {
      if (this.data.length > 0) {
        events.push(this.data.join("\n"));
        this.data = [];
      }

      return;
    }

    if (line.startsWith(":")) {
      return;
    }

    const colon = line.indexOf(":");
    const field = colon === -1 ? line : line.slice(0, colon);
    const raw = colon === -1 ? "" : line.slice(colon + 1);

    if (field === "data") {
      this.data.push(raw.startsWith(" ") ? raw.slice(1) : raw);
    }
  }

  push(chunk: string): string[] {
    const incoming = this.pendingCr && chunk.startsWith("\n") ? chunk.slice(1) : chunk;

    this.pendingCr = false;
    this.text += incoming;

    const events: string[] = [];
    let start = 0;

    for (let index = 0; index < this.text.length; index += 1) {
      const character = this.text[index];

      if (character !== "\n" && character !== "\r") {
        continue;
      }

      const line = this.text.slice(start, index);

      if (character === "\r") {
        if (index + 1 === this.text.length) {
          this.pendingCr = true;
        } else if (this.text[index + 1] === "\n") {
          index += 1;
        }
      }

      start = index + 1;
      this.acceptLine(line, events);
    }

    this.text = this.text.slice(start);

    return events;
  }
}
