// Client-side image intake: accept png/jpeg/webp/gif, downscale oversized bitmaps on a canvas
// before base64-encoding (the server's per-image ceiling, `limits.max_attachment_bytes`, is for
// clients that don't), and split data URLs into the wire attachment shape.

import type { ChatAttachment } from "@coldsmirk/drawboy-core";

export const SUPPORTED_IMAGE_TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/**
 * The longest edge an attachment keeps; matches common provider guidance (~1.5k px).
 */
const MAX_EDGE = 1568;

export interface ImageAttachment {
  /**
   * The (possibly downscaled) image as a data URL — the optimistic transcript preview.
   */
  dataUrl: string;
}

export function isSupportedImage(file: File): boolean {
  return SUPPORTED_IMAGE_TYPES.includes(file.type);
}

/**
 * The image files in a paste/drop payload.
 */
export function extractImageFiles(transfer: DataTransfer | null): File[] {
  if (!transfer) {
    return [];
  }

  return [...transfer.files].filter(file => isSupportedImage(file));
}

/**
 * Whether a drag carries files (the only drags the drop zone claims).
 */
export function isFileDrag(transfer: DataTransfer | null): boolean {
  return transfer?.types.includes("Files") ?? false;
}

function readAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();

    reader.addEventListener("load", () => {
      resolve(reader.result as string);
    });

    reader.addEventListener("error", () => {
      reject(reader.error ?? new Error("failed to read image"));
    });

    reader.readAsDataURL(file);
  });
}

/**
 * Encode one file for sending, downscaling anything whose longest edge exceeds the cap. GIFs
 * pass through untouched (re-encoding drops animation).
 */
export async function fileToImageAttachment(file: File): Promise<ImageAttachment> {
  const original = await readAsDataUrl(file);

  if (file.type === "image/gif") {
    return { dataUrl: original };
  }

  const image = await new Promise<HTMLImageElement>((resolve, reject) => {
    const element = new Image();

    element.addEventListener("load", () => {
      resolve(element);
    });

    element.addEventListener("error", () => {
      reject(new Error("failed to decode image"));
    });

    element.src = original;
  });

  const longest = Math.max(image.naturalWidth, image.naturalHeight);

  if (longest <= MAX_EDGE) {
    return { dataUrl: original };
  }

  const scale = MAX_EDGE / longest;
  const canvas = document.createElement("canvas");

  canvas.width = Math.round(image.naturalWidth * scale);
  canvas.height = Math.round(image.naturalHeight * scale);
  const context = canvas.getContext("2d");

  if (!context) {
    return { dataUrl: original };
  }

  context.drawImage(image, 0, 0, canvas.width, canvas.height);

  // JPEG for photographs' size, unless transparency may matter.
  const mime = file.type === "image/png" ? "image/png" : "image/jpeg";

  return { dataUrl: canvas.toDataURL(mime, 0.9) };
}

/**
 * Split a data URL into the wire attachment; null for a malformed one.
 */
export function splitDataUrl(dataUrl: string): ChatAttachment | null {
  const match = /^data:(?<mime>[^;]+);base64,(?<data>.+)$/.exec(dataUrl);

  if (!match?.groups) {
    return null;
  }

  return { media_type: match.groups.mime ?? "", data: match.groups.data ?? "" };
}

/**
 * The decoded size of a base64 data URL's payload, in bytes.
 */
export function dataUrlBytes(dataUrl: string): number {
  const data = splitDataUrl(dataUrl)?.data ?? "";
  const padding = data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0;

  return Math.floor((data.length * 3) / 4) - padding;
}
