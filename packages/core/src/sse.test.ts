import { describe, expect, it } from "vitest";

import { parseFrame } from "./protocol";
import { SseDataParser } from "./sse";

describe("SseDataParser", () => {
  it("parses a complete data frame", () => {
    const parser = new SseDataParser();

    expect(parser.push("data: {\"type\":\"finish\"}\n\n")).toEqual(["{\"type\":\"finish\"}"]);
  });

  it("buffers frames split across arbitrary chunk boundaries", () => {
    const parser = new SseDataParser();
    const whole = "data: {\"type\":\"text_delta\",\"id\":\"b1\",\"delta\":\"你好\"}\n\ndata: {\"type\":\"finish\"}\n\n";
    const collected: string[] = [];

    for (const character of whole) {
      collected.push(...parser.push(character));
    }

    expect(collected).toEqual([
      "{\"type\":\"text_delta\",\"id\":\"b1\",\"delta\":\"你好\"}",
      "{\"type\":\"finish\"}"
    ]);
  });

  it("handles CRLF separators", () => {
    const parser = new SseDataParser();

    expect(parser.push("data: {\"a\":1}\r\n\r\n")).toEqual(["{\"a\":1}"]);
  });

  it("joins multi-line data and skips comment lines", () => {
    const parser = new SseDataParser();

    expect(parser.push(": keep-alive\ndata: one\ndata: two\n\n")).toEqual(["one\ntwo"]);
  });

  it("holds a trailing partial frame until it completes", () => {
    const parser = new SseDataParser();

    expect(parser.push("data: {\"type\":\"fini")).toEqual([]);
    expect(parser.push("sh\"}\n\n")).toEqual(["{\"type\":\"finish\"}"]);
  });

  it("ignores comment-only keep-alive frames", () => {
    const parser = new SseDataParser();

    expect(parser.push(": ping\n\n")).toEqual([]);
  });
});

describe("parseFrame", () => {
  it("parses a tagged frame", () => {
    expect(parseFrame("{\"type\":\"text_delta\",\"id\":\"b1\",\"delta\":\"hi\"}")).toEqual({
      type: "text_delta",
      id: "b1",
      delta: "hi"
    });
  });

  it("returns null for malformed or untagged payloads", () => {
    expect(parseFrame("not json")).toBeNull();
    expect(parseFrame("42")).toBeNull();
    expect(parseFrame("{\"foo\":1}")).toBeNull();
  });
});
