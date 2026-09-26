import type { AdminClient, ConfigResponse } from "@coldsmirk/drawboy-core";

import { TransportError } from "@coldsmirk/drawboy-core";
import { fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { AssistantDrawer, AssistantPanel } from "./assistant-panel";
import { en, zhCN } from "./locales";
import { fakeClient, renderWithAssistant } from "./testing";

const CONFIG: ConfigResponse = {
  providers: [
    {
      id: "deepseek",
      label: "DeepSeek",
      default_model: "deepseek-v4-pro",
      requires_api_key: true,
      default_context_window: 131_072,
      local: false,
      probes: false
    },
    {
      id: "anthropic",
      label: "Anthropic",
      default_model: "claude-fable-5-1",
      requires_api_key: true,
      default_context_window: 1_000_000,
      local: false,
      probes: true
    }
  ],
  enabled: true,
  active: "deepseek",
  configs: {
    deepseek: {
      model: "",
      base_url: "",
      context_window: null,
      vision: false,
      reasoning_effort: null,
      has_api_key: true,
      profile: {
        window: 131_072,
        supports_vision: false,
        reasoning: true,
        source: "catalog"
      }
    },
    anthropic: {
      model: "",
      base_url: "",
      context_window: null,
      vision: true,
      reasoning_effort: null,
      has_api_key: true,
      profile: {
        window: 1_000_000,
        supports_vision: true,
        reasoning: true,
        source: "probed"
      }
    }
  }
};

function unused(): Promise<never> {
  return Promise.reject(new Error("not scripted"));
}

function adminClient(): AdminClient & { switched: string[] } {
  const switched: string[] = [];

  return {
    switched,
    fetchConfig: () => Promise.resolve(CONFIG),
    setState: patch => {
      switched.push(patch.active ?? "");

      return Promise.resolve({ ...CONFIG, active: patch.active ?? CONFIG.active });
    },
    saveProvider: unused,
    deleteProvider: unused,
    testProvider: unused,
    resolveModel: unused,
    listModels: unused,
    fetchMemoryPolicy: unused,
    saveMemoryPolicy: unused,
    listMemories: unused,
    createMemory: unused,
    updateMemory: unused,
    deleteMemory: unused
  };
}

describe("AssistantPanel", () => {
  it("reads the server's status and names the model without offering to switch it", async () => {
    const client = fakeClient();

    renderWithAssistant(<AssistantPanel />, client);

    expect(await screen.findByText("deepseek-v4-pro")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Switch model/ })).not.toBeInTheDocument();
  });

  it("lets an operator switch the model through the admin client", async () => {
    const client = fakeClient();
    const admin = adminClient();
    const refresh = vi.spyOn(client, "refreshStatus");

    renderWithAssistant(<AssistantPanel admin={admin} />, client);
    fireEvent.click(await screen.findByRole("button", { name: /Switch model/ }));
    fireEvent.click(await screen.findByText("Anthropic"));

    await vi.waitFor(() => expect(admin.switched).toEqual(["anthropic"]));
    await vi.waitFor(() => expect(refresh).toHaveBeenCalled());
  });

  it("shows the client's notice with the server's word, until dismissed", () => {
    const client = fakeClient({
      notice: {
        code: "send_rejected",
        error: new TransportError(409, "busy", "a turn is already running in this session")
      }
    });

    renderWithAssistant(<AssistantPanel />, client);

    expect(screen.getByText("The message was not sent.")).toBeInTheDocument();
    expect(screen.getByText("a turn is already running in this session")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText("The message was not sent.")).not.toBeInTheDocument();
  });

  it("leaves notices to a host that surfaces them itself", () => {
    const client = fakeClient({ notice: { code: "delete_failed" } });

    renderWithAssistant(<AssistantPanel notices={false} />, client);

    expect(screen.queryByText("The conversation could not be deleted.")).not.toBeInTheDocument();
  });

  it("hands focus back to the composer when a card it held goes away", async () => {
    const client = fakeClient({
      status: "streaming",
      pendingInteraction: {
        id: "i1",
        toolCallId: "c1",
        kind: "approval",
        name: "save_note",
        payload: {}
      }
    });

    renderWithAssistant(<AssistantPanel />, client);
    fireEvent.click(await screen.findByRole("button", { name: /Approve/ }));

    expect(client.answered).toEqual([{ approved: true }]);
    await vi.waitFor(() => expect(screen.getByRole("textbox")).toHaveFocus());
  });
});

describe("AssistantDrawer", () => {
  it("is a labelled, non-modal side panel", () => {
    const client = fakeClient();

    renderWithAssistant(<AssistantDrawer opened />, client);

    expect(screen.getByRole("complementary", { name: "AI assistant" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("keeps the conversation mounted while closed", () => {
    const client = fakeClient();
    const { rerender } = renderWithAssistant(<AssistantDrawer opened />, client);

    rerender(<AssistantDrawer opened={false} />);

    expect(document.querySelector(".drawboy-drawer")).not.toBeNull();
  });
});

describe("the locales", () => {
  it("say something for every code the protocol and the client send", () => {
    for (const locale of [en, zhCN]) {
      const texts = [
        ...Object.values(locale.notices),
        ...Object.values(locale.clientNotices),
        ...Object.values(locale.toolStates),
        ...Object.values(locale.failureClasses),
        ...Object.values(locale.compactionSeams)
      ];

      expect(texts.every(text => text.trim() !== "")).toBe(true);
      expect(Object.keys(locale.notices).toSorted()).toEqual(Object.keys(en.notices).toSorted());
    }
  });
});
