import type { AssistantPart } from "@coldsmirk/drawboy-core";

import type { ToolFace } from "../context";
import type { ToolPart } from "../transcript-blocks";

import { act, fireEvent, screen, within } from "@testing-library/react";
import { useEffect, useState } from "react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { zhCN } from "../locales";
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
    result: ({ summary }) => `${(JSON.parse(summary ?? "{}") as { count: number }).count} 条`,
    criteria: "状态为“待审批”"
  },
  read_record: {
    label: "查看记录",
    done: ({ input }) => `查看了${(input as { name?: string }).name ?? "记录"}`
  }
};

const QUIET: Record<string, ToolFace> = { quiet: { label: "整理", done: () => null } };

// A name the host looks up, `null` until it is in.
function useFound(found: Promise<string>): string | null {
  const [name, setName] = useState<string | null>(null);

  useEffect(() => {
    void found.then(setName);
  }, [found]);

  return name;
}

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

// What the line says of each of several calls (the stylesheet draws the separator between them).
function told(): string[] {
  return [...line().querySelectorAll(".drawboy-told")].map(call => call.textContent);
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
    expect(told()).toEqual(["查找了请假申请", "查看了陈建国", "查看了王敏"]);
  });

  it("says of a call among several that it did not succeed, never as one with those that did", () => {
    const { unmount } = show([
      call("c1", "read_record"),
      call("c2", "find_records"),
      call("c3", "find_records", { state: "output_unknown" }),
      call("c4", "find_records", { state: "output_unknown" }),
      call("c5", "find_records", { state: "output_error" })
    ]);

    expect(told()).toEqual(["查看了记录", "查找了请假申请", "查找了请假申请（结果未知）", "查找了请假申请（没有成功）"]);
    unmount();

    show([call("c1", "read_record"), call("c2", "find_records", { state: "interrupted" })]);
    expect(told()).toEqual(["查看了记录", "查找记录（未执行）"]);
  });

  it("leaves a call a host says nothing of out of the line, unless it did not succeed", () => {
    const tools: Record<string, ToolFace> = { ...TOOLS, quiet: { label: "整理", done: () => null } };
    const { unmount } = show([call("c1", "read_record"), call("c2", "quiet"), call("c3", "find_records")], false, { tools });
    const quiet = [...line().querySelectorAll(".drawboy-told")][1];

    // No separator is drawn before what is empty.
    expect(quiet).toBeEmptyDOMElement();
    unmount();

    show([call("c1", "read_record"), call("c2", "quiet", { state: "output_error" })], false, { tools });
    expect(told()).toEqual(["查看了记录", "整理（没有成功）"]);
  });

  it.each([
    { calls: "one call that says nothing", parts: [call("c1", "quiet")] },
    { calls: "several that say nothing", parts: [call("c1", "quiet"), call("c2", "quiet")] }
  ])("leaves no line at all for $calls", ({ parts }) => {
    show(parts, false, { tools: QUIET });

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    expect(screen.queryByRole("list")).not.toBeInTheDocument();
  });

  it("keeps the reasoning among calls that say nothing in reach, under its own name", async () => {
    show([call("c1", "quiet"), { type: "reasoning", text: "先查一下。" }, call("c2", "quiet")], false, { tools: QUIET });

    const only = screen.getByRole("button", { name: "思考过程" });

    fireEvent.click(only);
    expect(await screen.findByText("先查一下。")).toBeVisible();
  });

  it("draws the line once a call that said nothing comes to say something", async () => {
    const { promise: found, resolve: find } = Promise.withResolvers<string>();
    const tools: Record<string, ToolFace> = {
      looked: {
        done: function Looked() {
          return useFound(found);
        }
      }
    };

    show([call("c1", "looked")], false, { tools });
    expect(screen.queryByRole("button")).not.toBeInTheDocument();

    await act(() => {
      find("查看了王敏");

      return found;
    });
    expect(await screen.findByRole("button", { name: "查看了王敏" })).toBeVisible();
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

    expect(told()).toEqual(["准备了工具", "写入了记忆"]);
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

    expect(told()).toEqual(["查找了请假申请", "broken"]);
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
