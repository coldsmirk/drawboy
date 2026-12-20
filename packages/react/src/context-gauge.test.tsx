import { screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { ContextGauge } from "./context-gauge";
import { fakeClient, renderWithAssistant } from "./testing";

describe("ContextGauge", () => {
  it("draws its figure as one word, which its name holds whole", () => {
    renderWithAssistant(<ContextGauge />, fakeClient({
      usage: {
        used: 2621,
        max: 131_072,
        source: "reported"
      }
    }));

    const gauge = screen.getByRole("button", { name: /^Context/u });
    const figure = gauge.querySelector(".drawboy-gauge-figure");

    expect(figure?.childNodes).toHaveLength(1);
    expect(figure?.textContent).toBe("2%");
    expect(gauge).toHaveAccessibleName(expect.stringContaining("2%"));
  });
});
