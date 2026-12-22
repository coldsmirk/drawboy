// Client-side image intake: whatever image the browser reads becomes one the server takes — its type
// told by its bytes, since the server judges by them and a file's name may lie — and an oversized one
// is downscaled before it is sent.

import type { ChatAttachment } from "@coldsmirk/drawboy-core";

import { attachmentDataUrl, attachmentFromDataUrl, attachmentType } from "@coldsmirk/drawboy-core";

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

// The image drawn anew, its longest edge within the cap.
function redrawn(image: HTMLImageElement, type: string): string {
  const scale = Math.min(1, MAX_EDGE / Math.max(image.naturalWidth, image.naturalHeight));
  const canvas = document.createElement("canvas");
  const context = canvas.getContext("2d");

  if (context === null) {
    throw new Error("this environment cannot draw images");
  }

  canvas.width = Math.round(image.naturalWidth * scale);
  canvas.height = Math.round(image.naturalHeight * scale);
  context.drawImage(image, 0, 0, canvas.width, canvas.height);

  return canvas.toDataURL(type, 0.9);
}

function attachmentOf(dataUrl: string): ChatAttachment {
  const attachment = attachmentFromDataUrl(dataUrl);

  if (attachment === null) {
    throw new Error("failed to read image");
  }

  return attachment;
}

/**
 * An image file as a draft holds it, downscaled where its longest edge exceeds the cap. A GIF is
 * taken as it is (encoding it again drops the animation), and an image of a type the server does not
 * take is encoded anew. Rejects where the file is no image the browser reads.
 */
export async function fileToImageAttachment(file: File): Promise<ChatAttachment> {
  const original = attachmentOf(await readAsDataUrl(file));
  const type = attachmentType(original);

  if (type === "image/gif") {
    return { ...original, media_type: type };
  }

  const image = await decoded(attachmentDataUrl(original));

  if (type !== null && Math.max(image.naturalWidth, image.naturalHeight) <= MAX_EDGE) {
    return { ...original, media_type: type };
  }

  // JPEG for photographs' size, unless transparency may matter.
  return attachmentOf(redrawn(image, type === "image/png" ? "image/png" : "image/jpeg"));
}
