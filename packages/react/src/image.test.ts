// The type an image is sent as is what its bytes are, whatever its file is called.

import { afterEach, describe, expect, it, vi } from "vitest";

import { fileToImageAttachment } from "./image";

function base64(text: string): string {
  // eslint-disable-next-line unicorn/prefer-uint8array-base64 -- Node 24, which CI runs, has no toBase64
  return btoa(text);
}

const WEBP = "RIFF....WEBPVP8 ";

// The browser's decoder, for which every image is `edge` pixels wide and high, and its canvas.
function decoding(edge: number) {
  const encode = vi.fn((type: string) => `data:${type};base64,${base64("drawn anew")}`);

  vi.stubGlobal("Image", class extends EventTarget {
    naturalWidth = edge;
    naturalHeight = edge;

    get src() {
      return "";
    }

    set src(_url: string) {
      queueMicrotask(() => this.dispatchEvent(new Event("load")));
    }
  });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue({ drawImage: vi.fn() } as never);
  vi.spyOn(HTMLCanvasElement.prototype, "toDataURL").mockImplementation(type => encode(type ?? ""));

  return encode;
}

function named(name: string, type: string, bytes: string): File {
  return new File([bytes], name, { type });
}

describe("fileToImageAttachment", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it("names a WebP saved as photo.jpg for what it is", async () => {
    const encode = decoding(100);

    expect(await fileToImageAttachment(named("photo.jpg", "image/jpeg", WEBP))).toEqual({ media_type: "image/webp", data: base64(WEBP) });
    expect(encode).not.toHaveBeenCalled();
  });

  it("keeps the animation of a GIF, however it is named and large", async () => {
    const encode = decoding(5000);

    expect(await fileToImageAttachment(named("loop.png", "image/png", "GIF89a…"))).toMatchObject({ media_type: "image/gif" });
    expect(encode).not.toHaveBeenCalled();
  });

  it("draws anew what is too large, or of a type the server does not take", async () => {
    const encode = decoding(5000);

    expect(await fileToImageAttachment(named("wide.png", "image/png", WEBP))).toEqual({ media_type: "image/jpeg", data: base64("drawn anew") });
    decoding(100);
    expect(await fileToImageAttachment(named("scan.png", "image/png", "BM.............."))).toEqual({ media_type: "image/jpeg", data: base64("drawn anew") });
    expect(encode).toHaveBeenCalledTimes(1);
  });
});
