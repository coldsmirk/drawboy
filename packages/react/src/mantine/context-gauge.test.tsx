import { screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { en, zhCN } from "../locales";
import { ContextGauge } from "./context-gauge";
import { fakeClient, renderWithAssistant } from "./testing";

// A parenthetical, in either width: what a check of a name against its visible label leaves out
// of the name before it looks for the label there (axe-core's label-content-name-mismatch).
const PARENTHETICAL = /[(（][^()（）]*[)）]/gu;

describe("ContextGauge", () => {
  it.each([
    { language: "English", locale: en },
    { language: "Chinese", locale: zhCN }
  ])("begins its name in $language with the figure it draws, as one word outside any parenthetical", ({ locale }) => {
    renderWithAssistant(<ContextGauge />, fakeClient({
      usage: {
        used: 2621,
        max: 131_072,
        source: "reported"
      }
    }), { locale });

    const gauge = screen.getByRole("button", { name: /^2%/u });
    const figure = gauge.querySelector(".drawboy-gauge-figure");
    const name = gauge.getAttribute("aria-label") ?? "";

    expect(figure?.childNodes).toHaveLength(1);
    expect(figure?.textContent).toBe("2%");
    expect(name.replaceAll(PARENTHETICAL, "")).toMatch(/^2% /u);
  });
});
