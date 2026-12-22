import type { ToolPartView } from "../context";

import { fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { zhCN } from "../locales";
import { CallLine } from "./call-line";
import { fakeClient, renderWithAssistant } from "./testing";

function act(more: Partial<ToolPartView> = {}): ToolPartView {
  return {
    tool_call_id: "c1",
    name: "save_note",
    input: {
      title: "买牛奶",
      tags: ["家", "急"],
      due: { days: 3 }
    },
    state: "output_available",
    asked: "approval",
    summary: "{\"saved\":true}",
    ...more
  };
}

function show(part: ToolPartView, tools: Parameters<typeof renderWithAssistant>[2] = {}) {
  return renderWithAssistant(<CallLine part={part} />, fakeClient(), {
    locale: zhCN,
    tools: { save_note: { label: "保存笔记", failure: "标题已经用过" } },
    ...tools
  });
}

describe("CallLine", () => {
  it.each([
    ["output_available", "已执行"],
    ["output_denied", "没有执行"],
    ["approval_responded", "正在执行"],
    ["interrupted", "未执行"]
  ] as const)("says in words how an act that is %s came out", (state, words) => {
    show(act({ state }));

    expect(screen.getByRole("button")).toHaveTextContent(`保存笔记买牛奶${words}`);
  });

  it("says what went wrong with an act in the host's words, never in the tool's", () => {
    show(act({ state: "output_error", summary: "{\"error\":\"duplicate key\"}" }));

    expect(screen.getByRole("button")).toHaveTextContent("没有成功标题已经用过");
    expect(document.body).not.toHaveTextContent("duplicate key");
  });

  it("tells an unknown end from a call that never ran, and what to do about it", () => {
    show(act({ state: "output_unknown" }));

    expect(screen.getByRole("button")).toHaveTextContent("结果未知可能已经生效，请核对后再决定是否重试。");
  });

  it("opens onto what an approval asked, by name", async () => {
    const { container } = show(act());

    expect(screen.queryByText("tags")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button"));

    const tags = await screen.findByText("tags");

    expect(tags.nextElementSibling).toHaveTextContent("家急");
    expect(screen.getByText("days").nextElementSibling).toHaveTextContent("3");
    expect(container.querySelector(".drawboy-call")).not.toHaveTextContent("{");
  });

  it("opens onto the answers a question was given", async () => {
    const { rerender } = show(act({
      name: "ask_question",
      asked: "question",
      input: { questions: [] },
      summary: "{\"answers\":[{\"question\":\"覆盖还是新建？\",\"selected\":[\"新建\"]}]}"
    }));

    expect(screen.getByRole("button")).toHaveTextContent("向您提问已回答");
    fireEvent.click(screen.getByRole("button"));
    const question = await screen.findByText("覆盖还是新建？");

    expect(question.nextElementSibling).toHaveTextContent("新建");

    // An answer in no shape of the kit's own is a line that opens onto nothing.
    rerender(
      <CallLine part={act({
        name: "ask_question",
        asked: "question",
        summary: "…[clipped"
      })}
      />
    );
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("opens onto the host's own detail, and names the act from what it was asked", async () => {
    show(act({ input: { action: "approve" } }), {
      tools: {
        save_note: {
          label: input => (input as { action: string }).action === "approve" ? "同意" : "驳回",
          detail: ({ input }) => <p>{`为了 ${(input as { action: string }).action}`}</p>
        }
      }
    });

    expect(screen.getByRole("button")).toHaveTextContent("同意");
    fireEvent.click(screen.getByRole("button"));
    expect(await screen.findByText("为了 approve")).toBeInTheDocument();
  });

  it("is a line and no button where there is nothing to open", () => {
    show(act({ input: {} }));

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    expect(screen.getByText("已执行")).toBeInTheDocument();
  });
});
