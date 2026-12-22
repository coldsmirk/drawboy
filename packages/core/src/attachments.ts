// An image as it is sent, and as it is drawn: the wire's attachment and the data URL that shows it.

import type { ChatAttachment } from "./protocol";

const DATA_URL = /^data:(?<media>[^;,]+);base64,(?<data>.+)$/s;

/**
 * The data URL that draws an attachment, as the server writes it into a user message.
 */
export function attachmentDataUrl({ media_type: mediaType, data }: ChatAttachment): string {
  return `data:${mediaType};base64,${data}`;
}

/**
 * The attachment a data URL carries; `null` for one that carries none.
 */
export function attachmentFromDataUrl(dataUrl: string): ChatAttachment | null {
  const { media, data } = DATA_URL.exec(dataUrl)?.groups ?? {};

  return media === undefined || data === undefined ? null : { media_type: media, data };
}
