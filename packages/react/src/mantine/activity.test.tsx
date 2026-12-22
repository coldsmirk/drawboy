import type { AssistantPart, ToolPart } from "@coldsmirk/drawboy-core";

import type { CallStanding } from "../calls.testing";
import type { ToolFace } from "../faces";

import { act, fireEvent, screen, within } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { toolCall } from "../calls.testing";
import { zhCN } from "../locales";
import { Message } from "./message";
import { assistantMessage, fakeClient, renderWithAssistant } from "./testing";
import { ToolJson } from "./tool-detail";

const FOUND: CallStanding = { state: "output_available", output: { count: 3 } };
const QUERY = { query: "milk" };

function call(id: string, name: string, standing: CallStanding = FOUND, input: unknown = QUERY): ToolPart {
  return toolCall(id, name, standing, { input });
}

const FAILED: CallStanding = { state: "output_error", error: { message: "no such record" } };

const TOOLS: Record<string, ToolFace> = {
  find_records: {
    label: "查找记录",
    doing: "正在查找请假申请",
    done: "查找了请假申请",
    result: ({ call: found }) => found.state === "output_available" ? `${(found.output as { count: number }).count} 条` : null,
    description: "状态为“待审批”"
  },
  read_record: {
    label: "查看记录",
    done: ({ call: read }) => `查看了${(read.input as { name?: string }).name ?? "记录"}`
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
    show([call("c1", "read_record"), call("c2", "find_records", { state: "input_available" })], true);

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
        max_attempts: 3,
        delay_ms: 10,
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
      call("c2", "read_record", undefined, { name: "陈建国" }),
      call("c3", "find_records"),
      call("c4", "read_record", undefined, { name: "王敏" })
    ]);

    // What says the same of every call is said once.
    expect(line()).toHaveTextContent(/^查找了请假申请，查看了陈建国，查看了王敏$/);
  });

  it("says of a call among several that it did not succeed, never as one with those that did", () => {
    const { unmount } = show([
      call("c1", "read_record"),
      call("c2", "find_records"),
      call("c3", "find_records", { state: "output_unknown" }),
      call("c4", "find_records", { state: "output_unknown" }),
      call("c5", "find_records", FAILED)
    ]);

    expect(line()).toHaveTextContent(/^查看了记录，查找了请假申请，查找了请假申请（结果未知），查找了请假申请（没有成功）$/);
    unmount();

    show([call("c1", "read_record"), call("c2", "find_records", { state: "not_executed" })]);
    expect(line()).toHaveTextContent(/^查看了记录，查找记录（未执行）$/);
  });

  it("says a call by its label where the host's words for it say nothing", () => {
    show([call("c1", "read_record"), call("c2", "quiet", undefined, {})], false, {
      tools: { ...TOOLS, quiet: { label: "整理", done: () => null } }
    });

    expect(line()).toHaveTextContent(/^查看了记录，整理$/);
  });

  it("leaves a call the host hides out of the line, and tells the one it does not", () => {
    const tools: Record<string, ToolFace> = {
      ...TOOLS,
      quiet: { label: "整理", display: each => each.state === "output_available" ? "hidden" : "grouped" }
    };
    const { unmount } = show([call("c1", "read_record"), call("c2", "quiet"), call("c3", "find_records")], false, { tools });

    expect(line()).toHaveTextContent(/^查看了记录，查找了请假申请$/);
    unmount();

    show([call("c1", "read_record"), call("c2", "quiet", FAILED, {})], false, { tools });
    expect(line()).toHaveTextContent(/^查看了记录，整理（没有成功）$/);
  });

  it("opens onto one line per call: what it did, what came of it, what it went by", async () => {
    show([
      { type: "reasoning", text: "先查一下。" },
      call("c1", "find_records"),
      call("c2", "read_record", FAILED)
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
    const { unmount } = show([call("c1", "save_note", undefined, { title: "买牛奶" })], false, { tools: { save_note: { label: "保存笔记" } } });

    expect(line()).toHaveTextContent(/^保存笔记 买牛奶$/);
    unmount();

    show([call("c1", "save_note", { state: "input_available" })], true, { tools: {} });

    expect(line()).toHaveTextContent(/^save_note…$/);
  });

  it("has words of its own for drawboy's tools", () => {
    show([call("c1", "load_tool_group"), call("c2", "remember"), call("c3", "load_tool_group")]);

    expect(line()).toHaveTextContent(/^准备了工具，写入了记忆$/);
  });

  it("never says a call did what it had no time to", () => {
    show([call("c1", "find_records", { state: "not_executed" })]);

    expect(line()).toHaveTextContent(/^查找记录 · 未执行$/);
  });

  it("says what the label would where a host's words throw", async () => {
    show([call("c1", "find_records", { state: "output_available", output: null }), call("c2", "broken")], false, {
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
    show([call("c1", "find_records")], false, { defaultTool: { detail: ToolJson } });
    fireEvent.click(line());
    fireEvent.click(within(await screen.findByRole("listitem")).getByRole("button"));

    await vi.waitFor(() => expect(document.body).toHaveTextContent("\"query\": \"milk\""));
    expect(document.body).toHaveTextContent("\"count\": 3");
  });
});
