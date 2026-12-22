// Client-side image intake: accept png/jpeg/webp/gif, downscale oversized bitmaps on a canvas
// before base64-encoding (the server's per-image ceiling, `limits.max_attachment_bytes`, is for
// clients that don't).

import type { ChatAttachment } from "@coldsmirk/drawboy-core";

import { attachmentFromDataUrl } from "@coldsmirk/drawboy-core";

export const SUPPORTED_IMAGE_TYPES = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/**
 * The longest edge an attachment keeps; matches common provider guidance (~1.5k px).
 */
const MAX_EDGE = 1568;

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

// Decoded by the browser: a file that only names itself an image fails here.
function decoded(dataUrl: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const element = new Image();

    element.addEventListener("load", () => {
      resolve(element);
    });

    element.addEventListener("error", () => {
      reject(new Error("failed to decode image"));
    });

    element.src = dataUrl;
  });
}

// The image at the edge an attachment keeps; `original` where it already fits.
function downscaled(image: HTMLImageElement, type: string, original: string): string {
  const longest = Math.max(image.naturalWidth, image.naturalHeight);
  const canvas = document.createElement("canvas");
  const context = longest > MAX_EDGE ? canvas.getContext("2d") : null;

  if (context === null) {
    return original;
  }

  const scale = MAX_EDGE / longest;

  canvas.width = Math.round(image.naturalWidth * scale);
  canvas.height = Math.round(image.naturalHeight * scale);
  context.drawImage(image, 0, 0, canvas.width, canvas.height);

  // JPEG for photographs' size, unless transparency may matter.
  return canvas.toDataURL(type === "image/png" ? "image/png" : "image/jpeg", 0.9);
}

/**
 * An image file as a draft holds it, downscaled where its longest edge exceeds the cap. A GIF is
 * taken as it is (encoding it again drops the animation). Rejects where the file is no image the
 * browser reads.
 */
export async function fileToImageAttachment(file: File): Promise<ChatAttachment> {
  const original = await readAsDataUrl(file);
  const dataUrl = file.type === "image/gif" ? original : downscaled(await decoded(original), file.type, original);
  const attachment = attachmentFromDataUrl(dataUrl);

  if (attachment === null) {
    throw new Error("failed to read image");
  }

  return attachment;
}

/**
 * An attachment's decoded size, in bytes: what `limits.max_attachment_bytes` is held against.
 */
export function attachmentBytes({ data }: ChatAttachment): number {
  const padding = data.endsWith("==") ? 2 : data.endsWith("=") ? 1 : 0;

  return Math.floor((data.length * 3) / 4) - padding;
}
