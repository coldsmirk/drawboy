// An image as it is sent, and as it is drawn: the wire's attachment and the data URL that shows it.

import type { ChatAttachment } from "./protocol";

const SCHEME = "data:";
const ENCODING = ";base64,";

/**
 * The data URL that draws an attachment, as the server writes it into a user message.
 */
export function attachmentDataUrl({ media_type: mediaType, data }: ChatAttachment): string {
  return `${SCHEME}${mediaType}${ENCODING}${data}`;
}

/**
 * The attachment a data URL carries; `null` for one that carries none.
 */
export function attachmentFromDataUrl(dataUrl: string): ChatAttachment | null {
  const at = dataUrl.indexOf(ENCODING);
  const mediaType = dataUrl.slice(SCHEME.length, at);
  const data = dataUrl.slice(at + ENCODING.length);

  return dataUrl.startsWith(SCHEME) && at > SCHEME.length && !/[,;]/.test(mediaType) && data !== ""
    ? { media_type: mediaType, data }
    : null;
}

/**
 * An attachment's decoded size, in bytes: what `limits.max_attachment_bytes` is held against.
 */
export function attachmentBytes({ data }: ChatAttachment): number {
  const padding = data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0;

  return Math.floor((data.length * 3) / 4) - padding;
}

// How the base64 of each image the server takes begins: a PNG's and a JPEG's magic numbers, `RIFF` with
// `WEBP` at its ninth byte, and `GIF87a` or `GIF89a`. A character class stands where a signature ends
// or begins within a character.
const SIGNATURES: ReadonlyArray<[type: string, begins: RegExp]> = [
  ["image/png", /^iVBORw0KGg[o-r]/],
  ["image/jpeg", /^\/9j\//],
  ["image/webp", /^UklGR[g-v].{4}[BFJNRVZdhlptx159]XRUJQ/],
  ["image/gif", /^R0lGOD[dl]h/]
];

/**
 * What an attachment's bytes are, whatever its `media_type` says: the server refuses one that says
 * another. `null` for no image the server takes.
 */
export function attachmentType({ data }: Pick<ChatAttachment, "data">): string | null {
  return SIGNATURES.find(([, begins]) => begins.test(data))?.[0] ?? null;
}
