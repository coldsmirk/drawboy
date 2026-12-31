import type { ToolPart } from "@coldsmirk/drawboy-core";

import type { CallStanding } from "../calls.testing";

import { fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { approvalOf, DONE, OVERWRITE, questionsOf, toolCall } from "../calls.testing";
import { zhCN } from "../locales";
import { CallLine } from "./call-line";
import { fakeClient, renderWithAssistant } from "./testing";
import { ToolJson } from "./tool-detail";

const INPUT = {
  title: "买牛奶",
  tags: ["家", "急"],
  due: { days: 3 }
};

// A call of the user's approval.
function act(standing: CallStanding = DONE, input: unknown = INPUT): ToolPart {
  return toolCall("c1", "save_note", standing, { input, interactions: [approvalOf(input, { approved: true })] });
}

const FAILED: CallStanding = { state: "output_error", error: { message: "duplicate key" } };

function show(call: ToolPart, overrides: Parameters<typeof renderWithAssistant>[2] = {}) {
  return renderWithAssistant(<CallLine call={call} />, fakeClient(), {
    locale: zhCN,
    tools: { save_note: { label: "保存笔记", description: ({ call: each }) => each.state === "output_error" ? "标题已经用过" : null } },
    ...overrides
  });
}

describe("CallLine", () => {
  it.each([
    [DONE, "已执行"],
    [{ state: "output_denied" }, "没有执行"],
    [{ state: "approval_responded" }, "正在执行"],
    [{ state: "not_executed" }, "未执行"]
  ] satisfies Array<[CallStanding, string]>)("says in words how an act came out: %j", (standing, words) => {
    show(act(standing));

    expect(screen.getByRole("button")).toHaveTextContent(`保存笔记买牛奶${words}`);
  });

  it("says what went wrong with an act in the host's words, never in the tool's", () => {
    show(act(FAILED));

    expect(screen.getByRole("button")).toHaveTextContent("没有成功标题已经用过");
    expect(document.body).not.toHaveTextContent("duplicate key");
  });

  it("says beneath an unknown end what to do about it, beside what the host says of it", () => {
    show(act({ state: "output_unknown" }), { tools: { save_note: { label: "保存笔记", description: "对方没有回应" } } });

    expect(screen.getByRole("button")).toHaveTextContent("结果未知对方没有回应可能已经生效，请核对后再决定是否重试。");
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

  it("opens onto the answers a question was given: the options by their labels, and the user's words", async () => {
    show(toolCall("c1", "ask_question", DONE, {
      interactions: [
        questionsOf([{ ...OVERWRITE, multi_select: true }], {
          answers: [
            {
              question_id: "q1",
              selected: ["create"],
              text: "放进购物清单"
            }
          ]
        })
      ]
    }));

    expect(screen.getByRole("button")).toHaveTextContent("向您提问已回答");
    fireEvent.click(screen.getByRole("button"));
    const question = await screen.findByText("覆盖还是新建？");

    expect(question.nextElementSibling).toHaveTextContent("新建放进购物清单");
  });

  it("opens onto the host's own detail, and names the act from what it was asked", async () => {
    show(act(DONE, { action: "approve" }), {
      tools: {
        save_note: {
          label: ({ input }) => (input as { action: string }).action === "approve" ? "同意" : "驳回",
          detail: ({ call }) => <p>{`为了 ${(call.input as { action: string }).action}`}</p>
        }
      }
    });

    expect(screen.getByRole("button")).toHaveTextContent("同意");
    fireEvent.click(screen.getByRole("button"));
    expect(await screen.findByText("为了 approve")).toBeInTheDocument();
  });

  it("opens onto what the view was given of a failure, where a host asks for the JSON", async () => {
    show(act({ ...FAILED, clipped: true }), { defaultTool: { detail: ToolJson } });
    fireEvent.click(screen.getByRole("button", { expanded: false }));

    expect(await screen.findByText("错误")).toBeInTheDocument();
    expect(document.body).toHaveTextContent("\"message\": \"duplicate key\"");
    expect(screen.getByText("内容过长，此处仅为部分。")).toBeInTheDocument();
  });

  it("opens onto the images its tool gave, each named, and none where it gave none", async () => {
    const images = [{ src: "data:image/gif;base64,R0lGODlh" }, { src: "data:image/png;base64,iVBORw0KGgo=" }];

    show(toolCall("c1", "draw_page", {
      state: "output_available",
      output: null,
      images
    }));
    fireEvent.click(screen.getByRole("button"));

    expect(await screen.findByRole("img", { name: "结果图片 1" })).toHaveAttribute("src", images[0]?.src);
    expect(screen.getByRole("img", { name: "结果图片 2" })).toHaveAttribute("src", images[1]?.src);
  });

  it("is a line and no button where there is nothing to open", () => {
    show(act(DONE, {}));

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    expect(screen.getByText("已执行")).toBeInTheDocument();
  });
});
