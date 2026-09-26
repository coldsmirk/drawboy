import { describe, expect, it } from "vitest";

import { SseDataParser } from "./sse";

function feed(chunks: string[]): string[] {
  const parser = new SseDataParser();

  return chunks.flatMap(chunk => parser.push(chunk));
}

describe("SseDataParser", () => {
  it("dispatches each event's data at its blank line", () => {
    expect(feed(["data: {\"a\":1}\n\ndata: {\"b\":2}\n\n"])).toEqual(["{\"a\":1}", "{\"b\":2}"]);
  });

  it("keeps a partial event buffered across chunks, split anywhere", () => {
    const body = "data: {\"type\":\"text_delta\",\"delta\":\"你好\"}\n\n";

    for (let cut = 0; cut <= body.length; cut += 1) {
      expect(feed([body.slice(0, cut), body.slice(cut)])).toEqual(["{\"type\":\"text_delta\",\"delta\":\"你好\"}"]);
    }
  });

  it("accepts LF, CR, and CRLF line ends — a CRLF split across chunks included", () => {
    expect(feed(["data: a\r\n\r\ndata: b\r\r"])).toEqual(["a", "b"]);
    expect(feed(["data: c\r", "\n\r", "\n"])).toEqual(["c"]);
  });

  it("joins multi-line data and ignores comments and unused fields", () => {
    expect(feed([": keep-alive\n\nevent: x\nid: 7\nretry: 10\ndata: one\ndata:two\n\n"])).toEqual(["one\ntwo"]);
  });

  it("dispatches nothing for an event without data", () => {
    expect(feed([": ping\n\n\n\n"])).toEqual([]);
  });
});
