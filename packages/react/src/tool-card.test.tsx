import { fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { Message } from "./message";
import { assistantMessage, fakeClient, renderWithAssistant } from "./testing";
import { ToolCard } from "./tool-card";

describe("ToolCard", () => {
  it("labels every state from the locale and marks the card", () => {
    const client = fakeClient();
    const { container } = renderWithAssistant(
      <ToolCard
        part={{
          tool_call_id: "c1",
          name: "save_note",
          input: { title: "hi" },
          state: "approval_requested"
        }}
      />,
      client,
      { tools: { save_note: { label: "保存笔记" } } }
    );

    expect(screen.getByText("保存笔记")).toBeInTheDocument();
    expect(screen.getByText("Awaiting approval")).toBeInTheDocument();
    expect(container.querySelector("[data-state=\"approval_requested\"]")).not.toBeNull();
    // The headline argument surfaces onto the header.
    expect(screen.getByText("hi")).toBeInTheDocument();
    // No registered icon: the generic tool glyph leads the header.
    expect(container.querySelector(":scope .drawboy-tool-icon [data-icon=\"tool\"]")).not.toBeNull();
  });

  it("shows a call whose input is still streaming as preparing", () => {
    renderWithAssistant(
      <ToolCard
        part={{
          tool_call_id: "c1",
          name: "save_note",
          input: null,
          state: "input_streaming"
        }}
      />,
      fakeClient()
    );

    expect(screen.getByText("Preparing")).toBeInTheDocument();
  });

  it("discloses its input and output behind an expandable header", async () => {
    renderWithAssistant(
      <ToolCard
        part={{
          tool_call_id: "c1",
          name: "save_note",
          input: { title: "hi" },
          state: "output_available",
          summary: "{\"saved\":true}"
        }}
      />,
      fakeClient()
    );

    const header = screen.getByRole("button", { expanded: false });

    // Collapsed, the body is not mounted at all.
    expect(screen.queryByText("Result")).not.toBeInTheDocument();
    fireEvent.click(header);
    expect(header).toHaveAttribute("aria-expanded", "true");

    const body = header.getAttribute("aria-controls") ?? "";

    expect(document.querySelector(`[id="${CSS.escape(body)}"]`)).not.toBeNull();
    expect(await screen.findByText("Result")).toBeInTheDocument();
  });

  it("prefers the registered icon and falls back to built-in icons by name", () => {
    const client = fakeClient();
    const { container } = renderWithAssistant(
      <>
        <ToolCard
          part={{
            tool_call_id: "c1",
            name: "save_note",
            input: {},
            state: "output_available"
          }}
        />

        <ToolCard
          part={{
            tool_call_id: "c2",
            name: "remember",
            input: {},
            state: "output_available"
          }}
        />
      </>,
      client,
      { tools: { save_note: { icon: <svg data-testid="host-icon" /> } } }
    );

    expect(screen.getByTestId("host-icon")).toBeInTheDocument();
    // The built-in memory tool carries its own default icon, and its locale label.
    expect(container.querySelector("[data-icon=\"bookmark\"]")).not.toBeNull();
    expect(screen.getByText("Remember")).toBeInTheDocument();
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
  it("routes tool parts through a registered render when present", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Message
        live={false}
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
      { tools: { special_tool: { render: part => <div data-testid="custom-tool">{part.name}</div> } } }
    );

    expect(screen.getByTestId("custom-tool")).toHaveTextContent("special_tool");
  });

  it("falls back to the default card when a host renderer throws", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Message
        live={false}
        message={assistantMessage([
          {
            type: "tool",
            tool_call_id: "c1",
            name: "fragile_tool",
            input: {},
            state: "output_available",
            summary: "{}"
          },
          {
            type: "data",
            tool_call_id: "c1",
            data_type: "chart",
            payload: null
          },
          { type: "text", text: "Still here." }
        ])}
      />,
      client,
      {
        tools: {
          fragile_tool: {
            render: () => {
              throw new Error("host bug");
            }
          }
        },
        dataRenderers: {
          chart: () => {
            throw new Error("host bug");
          }
        }
      }
    );

    // The tool shows its default card, the data part a quiet note, and the rest renders on.
    expect(screen.getByText("fragile_tool")).toBeInTheDocument();
    expect(screen.getByText("This part could not be displayed.")).toBeInTheDocument();
    expect(screen.getByText("Still here.")).toBeInTheDocument();
  });

  it("renders notices from the locale, unknown codes included, and data through the sources convention", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Message
        live={false}
        message={assistantMessage([
          { type: "step_start" },
          {
            type: "data",
            tool_call_id: "c1",
            data_type: "sources",
            payload: [
              { title: "drawboy docs", url: "https://example.com" },
              { title: "not a link", url: "data:text/html,hi" }
            ]
          },
          { type: "notice", code: "tool_timeout" },
          { type: "notice", code: "from_the_future" as "cancelled" },
          {
            type: "error",
            code: "rate_limited",
            message: "server wording"
          },
          {
            type: "error",
            code: "commit_failed",
            message: "The record could not be saved."
          }
        ])}
      />,
      client
    );

    expect(screen.getByText("drawboy docs")).toHaveAttribute("href", "https://example.com");
    expect(screen.queryByText("not a link")).not.toBeInTheDocument();
    expect(screen.getByText(/ran past its time budget/)).toBeInTheDocument();
    expect(screen.getByText("The reply stopped (from_the_future).")).toBeInTheDocument();
    // A provider failure speaks the UI's language; a code the locale lacks keeps the server's words.
    expect(screen.getByText("The provider is rate limiting")).toBeInTheDocument();
    expect(screen.queryByText("server wording")).not.toBeInTheDocument();
    expect(screen.getByText("The record could not be saved.")).toBeInTheDocument();
  });
});
