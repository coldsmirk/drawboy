import type { AssistantPart } from "@coldsmirk/drawboy-core";

import type { ToolFace } from "./context";
import type { ToolPart } from "./transcript-blocks";

import { act, fireEvent, screen, within } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { zhCN } from "./locales";
import { Message } from "./message";
import { assistantMessage, fakeClient, renderWithAssistant } from "./testing";
import { ToolJson } from "./tool-detail";

function call(id: string, name: string, more: Partial<ToolPart> = {}): ToolPart {
  return {
    type: "tool",
    tool_call_id: id,
    name,
    input: { query: "milk" },
    state: "output_available",
    summary: "{\"count\":3}",
    ...more
  };
}

const TOOLS: Record<string, ToolFace> = {
  find_records: {
    label: "查找记录",
    doing: "正在查找请假申请",
    done: "查找了请假申请",
    found: ({ summary }) => `${(JSON.parse(summary ?? "{}") as { count: number }).count} 条`,
    by: "状态为“待审批”"
  },
  read_record: {
    label: "查看记录",
    done: ({ input }) => `查看了${(input as { name?: string }).name ?? "记录"}`
  }
};

function show(parts: AssistantPart[], live = false, overrides: Parameters<typeof renderWithAssistant>[2] = {}) {
  const client = fakeClient();
  const result = renderWithAssistant(<Message live={live} message={assistantMessage(parts)} />, client, {
    locale: zhCN,
    tools: TOOLS,
    ...overrides
  });

  return { client, ...result };
}

function line(): HTMLElement {
  return screen.getAllByRole("button")[0]!;
}

describe("Activity", () => {
  it("says what the turn is doing while it runs", () => {
    show([call("c1", "read_record"), call("c2", "find_records", { state: "input_available", summary: undefined })], true);

    expect(line()).toHaveTextContent(/^正在查找请假申请$/);
  });

  it("says the model is thinking between two calls", () => {
    show([call("c1", "find_records")], true);

    expect(line()).toHaveTextContent(/^正在思考…$/);
  });

  it("leaves a provider's hiccup to the line that says it", () => {
    const { client } = show([call("c1", "find_records")], true);

    act(() => client.setState({
      retry: {
        attempt: 1,
        maxAttempts: 3,
        delayMs: 10,
        code: "overloaded"
      }
    }));

    expect(line()).toHaveTextContent("查找了请假申请 · 3 条");
  });

  it("says what a lone call did and what came of it, and several calls each by what they did", () => {
    const { unmount } = show([call("c1", "find_records")]);

    expect(line()).toHaveTextContent(/^查找了请假申请 · 3 条$/);
    unmount();

    show([
      call("c1", "find_records"),
      call("c2", "read_record", { input: { name: "陈建国" } }),
      call("c3", "find_records"),
      call("c4", "read_record", { input: { name: "王敏" } })
    ]);

    // What says the same of every call is said once.
    expect(line()).toHaveTextContent(/^查找了请假申请，查看了陈建国，查看了王敏$/);
  });

  it("opens onto one line per call: what it did, what came of it, what it went by", async () => {
    show([
      { type: "reasoning", text: "先查一下。" },
      call("c1", "find_records"),
      call("c2", "read_record", { state: "output_error", summary: "{\"error\":\"no such record\"}" })
    ]);

    expect(screen.queryByRole("list")).not.toBeInTheDocument();
    fireEvent.click(line());

    const steps = await screen.findAllByRole("listitem");

    expect(steps).toHaveLength(3);
    expect(steps[0]).toHaveTextContent("思考过程");
    expect(steps[1]).toHaveTextContent("查找了请假申请 · 3 条状态为“待审批”");
    expect(steps[2]).toHaveTextContent("查看了记录 · 没有成功");
    // Neither the arguments nor the answer, as they went over the wire.
    expect(document.body).not.toHaveTextContent("milk");
    expect(document.body).not.toHaveTextContent("no such record");
  });

  it("falls back to the label and what the call is about, then to the wire's name", () => {
    const { unmount } = show([call("c1", "save_note", { input: { title: "买牛奶" } })], false, { tools: { save_note: { label: "保存笔记" } } });

    expect(line()).toHaveTextContent(/^保存笔记 买牛奶$/);
    unmount();

    show([call("c1", "save_note", { state: "input_available" })], true, { tools: {} });

    expect(line()).toHaveTextContent(/^save_note…$/);
  });

  it("has words of its own for the kit's tools", () => {
    show([call("c1", "load_tool_group"), call("c2", "remember"), call("c3", "load_tool_group")]);

    expect(line()).toHaveTextContent(/^准备了工具，写入了记忆$/);
  });

  it("never says a call did what it had no time to", () => {
    show([call("c1", "find_records", { state: "interrupted" })]);

    expect(line()).toHaveTextContent(/^查找记录 · 未执行$/);
  });

  it("says what the label would where a host's words throw", async () => {
    show([call("c1", "find_records", { summary: "not json" }), call("c2", "broken")], false, {
      tools: {
        ...TOOLS,
        broken: {
          label: () => {
            throw new Error("host bug");
          },
          done: () => {
            throw new Error("host bug");
          }
        }
      }
    });

    expect(line()).toHaveTextContent(/^查找了请假申请，broken$/);
    fireEvent.click(line());
    const [first] = await screen.findAllByRole("listitem");

    expect(first).toHaveTextContent(/^查找了请假申请状态为“待审批”$/);
  });

  it("draws the wire's JSON only where a host asks for it", async () => {
    show([call("c1", "find_records")], false, { toolDetail: part => <ToolJson part={part} /> });
    fireEvent.click(line());
    fireEvent.click(within(await screen.findByRole("listitem")).getByRole("button"));

    await vi.waitFor(() => expect(document.body).toHaveTextContent("\"query\": \"milk\""));
    expect(document.body).toHaveTextContent("\"count\": 3");
  });
});
