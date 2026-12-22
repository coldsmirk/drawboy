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

// Nothing is ever on view, or off it, without a layout: a spec that needs either says so itself.
class IntersectionObserverStub {
  observe = vi.fn();
  unobserve = vi.fn();
  disconnect = vi.fn();
  takeRecords = vi.fn();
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

// jsdom lays nothing out, and the transcript is virtualized: inside it, every box reports a
// nominal size, so the viewport has room and each message a height (everywhere else stays zero).
const NOMINAL_BOX = 100;

function nominalBox(this: HTMLElement): number {
  // eslint-disable-next-line unicorn/no-this-outside-of-class -- a prototype getter: `this` is the element measured.
  return this.closest(".drawboy-conversation") === null ? 0 : NOMINAL_BOX;
}

Object.defineProperties(HTMLElement.prototype, {
  clientHeight: { configurable: true, get: nominalBox },
  clientWidth: { configurable: true, get: nominalBox },
  offsetHeight: { configurable: true, get: nominalBox },
  offsetWidth: { configurable: true, get: nominalBox }
});
