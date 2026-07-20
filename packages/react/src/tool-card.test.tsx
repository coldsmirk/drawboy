import { screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { Message } from "./message";
import { assistantMessage, fakeClient, renderWithAssistant } from "./testing";
import { ToolCard } from "./tool-card";

describe("ToolCard", () => {
  it("labels every state from the locale and marks the card", () => {
    const client = fakeClient();
    const { rerender: _skip, container } = renderWithAssistant(
      <ToolCard
        part={{
          tool_call_id: "c1",
          name: "save_note",
          input: { title: "hi" },
          state: "approval_requested"
        }}
      />,
      client,
      { toolLabels: { save_note: "保存笔记" } }
    );

    expect(screen.getByText("保存笔记")).toBeInTheDocument();
    expect(screen.getByText("Awaiting approval")).toBeInTheDocument();
    expect(container.querySelector("[data-state=\"approval_requested\"]")).not.toBeNull();
    // The headline argument surfaces onto the header.
    expect(screen.getByText("hi")).toBeInTheDocument();
  });

  it("renders denied and interrupted states distinctly", () => {
    const client = fakeClient();

    renderWithAssistant(
      <>
        <ToolCard
          part={{
            tool_call_id: "c1",
            name: "save_note",
            input: {},
            state: "output_denied",
            summary: "{\"error\":\"declined\",\"denied\":true}"
          }}
        />

        <ToolCard
          part={{
            tool_call_id: "c2",
            name: "save_note",
            input: {},
            state: "interrupted"
          }}
        />
      </>,
      client
    );

    expect(screen.getByText("Denied")).toBeInTheDocument();
    expect(screen.getByText("Interrupted")).toBeInTheDocument();
  });
});

describe("Message part routing", () => {
  it("routes tool parts through host toolRenderers when registered", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Message
        streaming={false}
        message={assistantMessage([
          { type: "step_start" },
          {
            type: "tool",
            tool_call_id: "c1",
            name: "special_tool",
            input: {},
            state: "output_available",
            summary: "{}"
          }
        ])}
      />,
      client,
      {
        toolRenderers: {
          // eslint-disable-next-line @typescript-eslint/naming-convention -- tool wire names are snake_case by protocol
          special_tool: part => <div data-testid="custom-tool">{part.name}</div>
        }
      }
    );

    expect(screen.getByTestId("custom-tool")).toHaveTextContent("special_tool");
  });

  it("renders notices from the locale and data frames through the sources convention", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Message
        streaming={false}
        message={assistantMessage([
          { type: "step_start" },
          {
            type: "data",
            data_type: "sources",
            payload: [{ title: "drawboy docs", url: "https://example.com" }]
          },
          { type: "notice", code: "tool_timeout" }
        ])}
      />,
      client
    );

    expect(screen.getByText("drawboy docs")).toHaveAttribute("href", "https://example.com");
    expect(screen.getByText(/ran past its time budget/)).toBeInTheDocument();
  });
});
