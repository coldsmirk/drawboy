import { vi } from "vitest";

import "@testing-library/jest-dom/vitest";

// Browser APIs Mantine components read that jsdom does not implement.
Object.defineProperty(globalThis, "matchMedia", {
  configurable: true,
  writable: true,
  value: (query: string) => {
    return {
      matches: false,
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(() => false)
    };
  }
});

class ResizeObserverStub {
  observe = vi.fn();
  unobserve = vi.fn();
  disconnect = vi.fn();
}

vi.stubGlobal("ResizeObserver", ResizeObserverStub);

function noRecords(): IntersectionObserverEntry[] {
  return [];
}

// Everything is in view: renderers that wait for the viewport (diagrams) render at once.
class IntersectionObserverStub {
  readonly #callback: IntersectionObserverCallback;

  observe = vi.fn((target: Element) => {
    this.#callback([{ isIntersecting: true, target } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
  });

  unobserve = vi.fn();
  disconnect = vi.fn();
  takeRecords = vi.fn(noRecords);

  constructor(callback: IntersectionObserverCallback) {
    this.#callback = callback;
  }
}

vi.stubGlobal("IntersectionObserver", IntersectionObserverStub);

// The font loading API (Mantine's autosizing Textarea re-measures when fonts load).
Object.defineProperty(document, "fonts", {
  configurable: true,
  value: {
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    ready: Promise.resolve()
  }
});
HTMLElement.prototype.scrollIntoView = vi.fn();
HTMLElement.prototype.scrollTo = vi.fn();
