import { describe, expect, it } from "vitest";

import { attachmentBytes, attachmentDataUrl, attachmentFromDataUrl, attachmentType } from "./attachments";

function encoded(bytes: Iterable<number>): string {
  // eslint-disable-next-line unicorn/prefer-uint8array-base64 -- Node 24, which CI runs, has no toBase64
  return btoa(String.fromCodePoint(...bytes));
}

function ascii(text: string): number[] {
  return [...text].map(character => character.codePointAt(0)!);
}

// Every value the byte after a signature, or between its halves, can have.
const ANY_BYTE = Array.from({ length: 256 }, (_, byte) => byte);

describe("attachmentType", () => {
  it.each([
    { type: "image/png", begins: (byte: number) => [0x89, ...ascii("PNG\r\n"), 0x1A, 0x0A, byte] },
    { type: "image/jpeg", begins: (byte: number) => [0xFF, 0xD8, 0xFF, byte] },
    { type: "image/webp", begins: (byte: number) => [...ascii("RIFF"), byte, byte, byte, byte, ...ascii("WEBP"), byte] },
    { type: "image/gif", begins: (byte: number) => [...ascii("GIF89a"), byte] },
    { type: "image/gif", begins: (byte: number) => [...ascii("GIF87a"), byte] }
  ])("tells $type by its bytes, whatever follows", ({ type, begins }) => {
    expect(ANY_BYTE.filter(byte => attachmentType({ data: encoded(begins(byte)) }) !== type)).toEqual([]);
  });

  it.each([
    { name: "a WAV", bytes: ascii("RIFF....WAVEfmt ") },
    { name: "a BMP", bytes: ascii("BM..............") },
    { name: "an SVG", bytes: ascii("<svg xmlns='http://www.w3.org/2000/svg'/>") },
    { name: "nothing", bytes: [] }
  ])("takes $name for no image the server takes", ({ bytes }) => {
    expect(attachmentType({ data: encoded(bytes) })).toBeNull();
  });
});

describe("a data URL", () => {
  it("is read back as the attachment it draws", () => {
    const attachment = { media_type: "image/png", data: "iVBORw0KGgo=" };

    expect(attachmentFromDataUrl(attachmentDataUrl(attachment))).toEqual(attachment);
    expect(attachmentBytes(attachment)).toBe(8);
  });

  it.each(["", "https://example.com/a.png", "data:image/png,raw", "data:;base64,AAAA", "data:image/png;base64,", "data:text/plain;charset=utf-8;base64,AAAA"])("carries no attachment as %j", dataUrl => {
    expect(attachmentFromDataUrl(dataUrl)).toBeNull();
  });
});
