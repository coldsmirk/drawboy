import type { AdminClient, ConfigResponse } from "@coldsmirk/drawboy-core";

import { currentModel, TransportError } from "@coldsmirk/drawboy-core";
import { Modal } from "@mantine/core";
import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { en, zhCN } from "../locales";
import { AssistantDrawer, AssistantPanel } from "./assistant-panel";
import { fakeClient, FLASH, PRO, renderWithAssistant, STATUS, waitingApproval } from "./testing";

const CONFIG: ConfigResponse = {
  providers: [
    {
      id: "deepseek",
      label: "DeepSeek",
      default_model: "deepseek-v4-pro",
      requires_api_key: true,
      requires_endpoint: false,
      default_context_window: 131_072,
      local: false,
      probes: false
    },
    {
      id: "anthropic",
      label: "Anthropic",
      default_model: "claude-fable-5-1",
      requires_api_key: true,
      requires_endpoint: false,
      default_context_window: 1_000_000,
      local: false,
      probes: true
    },
    {
      id: "openai_compatible",
      label: "OpenAI-compatible",
      default_model: "",
      requires_api_key: false,
      requires_endpoint: true,
      default_context_window: 32_768,
      local: true,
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
      missing: null,
      profile: {
        window: 131_072,
        supports_vision: false,
        vision_declared: false,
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
      missing: null,
      profile: {
        window: 1_000_000,
        supports_vision: true,
        vision_declared: false,
        reasoning: true,
        source: "probed"
      }
    },
    openai_compatible: {
      model: "qwen3-32b",
      base_url: "",
      context_window: null,
      vision: false,
      reasoning_effort: null,
      has_api_key: false,
      missing: "endpoint",
      profile: {
        window: 32_768,
        supports_vision: false,
        vision_declared: false,
        reasoning: false,
        source: "default"
      }
    }
  },
  offered: []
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
    saveOffered: unused,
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
  it("reads the server's status and names the model, with nothing to pick among one", async () => {
    const client = fakeClient();

    renderWithAssistant(<AssistantPanel />, client);

    expect(await screen.findByText("deepseek-v4-pro")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Default model|Choose a model/ })).not.toBeInTheDocument();
  });

  it("lets an operator switch the default model through the admin client", async () => {
    const client = fakeClient();
    const admin = adminClient();
    const refresh = vi.spyOn(client, "refreshStatus");

    renderWithAssistant(<AssistantPanel admin={admin} />, client);
    fireEvent.click(await screen.findByRole("button", { name: /Default model/ }));
    fireEvent.click(await screen.findByText("Anthropic"));

    await vi.waitFor(() => expect(admin.switched).toEqual(["anthropic"]));
    await vi.waitFor(() => expect(refresh).toHaveBeenCalled());
  });

  it("marks a configuration that cannot run with what it lacks, and offers no switch to it", async () => {
    const admin = adminClient();

    renderWithAssistant(<AssistantPanel admin={admin} />, fakeClient(), { locale: zhCN });
    fireEvent.click(await screen.findByRole("button", { name: /默认模型/ }));
    expect(await screen.findByText("需配置地址")).toBeInTheDocument();
    fireEvent.click(screen.getByText("OpenAI-compatible"));
    expect(admin.switched).toEqual([]);
  });

  it("keeps an Escape pressed in it, or in a dialog it opened, from the host's dialog beneath", async () => {
    const hostClosed = vi.fn();

    renderWithAssistant(
      <>
        <Modal opened title="Host editor" onClose={hostClosed}>
          <input aria-label="Host field" />
        </Modal>

        <AssistantPanel admin={adminClient()} />
      </>,
      fakeClient()
    );

    const composer = screen.getByPlaceholderText(en.composerPlaceholder);

    act(() => composer.focus());
    fireEvent.keyDown(composer, { key: "Escape" });

    fireEvent.click(await screen.findByRole("button", { name: /Default model/ }));

    const switcher = await screen.findByRole("dialog", { name: en.modelSwitcherTitle });

    act(() => switcher.focus());
    fireEvent.keyDown(switcher, { key: "Escape" });

    await vi.waitFor(() => expect(screen.queryByRole("dialog", { name: en.modelSwitcherTitle })).not.toBeInTheDocument());
    expect(hostClosed).not.toHaveBeenCalled();

    // The host's own Escape still closes its dialog.
    const field = screen.getByLabelText("Host field");

    act(() => field.focus());
    fireEvent.keyDown(field, { key: "Escape" });
    expect(hostClosed).toHaveBeenCalledOnce();
  });

  it("closes the switcher as the host's settings link is followed", async () => {
    renderWithAssistant(<AssistantPanel admin={adminClient()} settingsLink={<a href="#settings">Providers</a>} />, fakeClient());
    fireEvent.click(await screen.findByRole("button", { name: /Default model/ }));
    fireEvent.click(await screen.findByRole("link", { name: "Providers" }));

    await vi.waitFor(() => expect(screen.queryByRole("dialog", { name: en.modelSwitcherTitle })).not.toBeInTheDocument());
  });

  it("lets the user pick among the models on offer", async () => {
    const client = fakeClient({}, { ...STATUS, models: [PRO, FLASH] });

    renderWithAssistant(<AssistantPanel />, client);
    fireEvent.click(await screen.findByRole("button", { name: "Choose a model (now deepseek-v4-pro)" }));

    const options = await screen.findAllByRole("menuitemradio");

    expect(options.map(option => option.textContent)).toEqual(["deepseek-v4-proDefault", "V4 Flashdeepseek-v4-flash"]);
    expect(options[0]).toHaveAttribute("aria-checked", "true");

    fireEvent.click(screen.getByRole("menuitemradio", { name: /V4 Flash/ }));

    expect(currentModel(client.getState())).toBe(FLASH);
    expect(await screen.findByRole("button", { name: "Choose a model (now V4 Flash)" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Default model/ })).not.toBeInTheDocument();
  });

  it("measures the context against the picked model's window", async () => {
    const client = fakeClient({
      sessionId: "s1",
      usage: {
        used: 32_768,
        max: 131_072,
        source: "reported"
      }
    }, {
      ...STATUS,
      models: [PRO, FLASH]
    });

    renderWithAssistant(<AssistantPanel />, client);

    expect(await screen.findByRole("button", { name: /^25% of context used \(33k \/ 131k\)/ })).toBeInTheDocument();

    fireEvent.click(await screen.findByRole("button", { name: /Choose a model/ }));
    fireEvent.click(await screen.findByRole("menuitemradio", { name: /V4 Flash/ }));

    expect(await screen.findByRole("button", { name: /^50% of context used \(33k \/ 66k\)/ })).toBeInTheDocument();
  });

  it("gives an operator's picker the way to the default-model switcher", async () => {
    const client = fakeClient({}, { ...STATUS, models: [PRO, FLASH] });

    renderWithAssistant(<AssistantPanel admin={adminClient()} />, client);
    fireEvent.click(await screen.findByRole("button", { name: /Choose a model/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Change the default model…" }));

    expect(await screen.findByText("Anthropic")).toBeInTheDocument();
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

  it("says a refusal it knows by code in the locale's words, not the server's", () => {
    const client = fakeClient({
      notice: {
        code: "send_rejected",
        error: new TransportError(503, "not_configured", "the assistant is not configured")
      }
    });

    renderWithAssistant(<AssistantPanel />, client);

    expect(screen.getByText("The assistant is off, or no model is configured for it.")).toBeInTheDocument();
    expect(screen.queryByText("the assistant is not configured")).not.toBeInTheDocument();
  });

  it("shows a loader, not its welcome, while a conversation loads into an empty view", () => {
    const client = fakeClient({ loadingSession: true });

    renderWithAssistant(<AssistantPanel suggestions={["Anything new?"]} />, client);

    expect(screen.getByLabelText("Loading the conversation…")).toBeInTheDocument();
    expect(screen.queryByText("How can I help?")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Anything new?" })).not.toBeInTheDocument();
  });

  it("takes no input while the assistant is off", async () => {
    const client = fakeClient({}, {
      ...STATUS,
      enabled: false,
      models: [],
      default_model: null
    });

    renderWithAssistant(<AssistantPanel suggestions={["Anything new?"]} />, client);

    await vi.waitFor(() => expect(screen.getByRole("textbox")).toBeDisabled());
    expect(screen.getByRole("textbox")).toHaveAttribute("placeholder", "The assistant is off.");
    expect(screen.queryByRole("button", { name: "Anything new?" })).not.toBeInTheDocument();
  });

  it("leaves notices to a host that surfaces them itself", () => {
    const client = fakeClient({ notice: { code: "delete_failed" } });

    renderWithAssistant(<AssistantPanel notices={false} />, client);

    expect(screen.queryByText("The conversation could not be deleted.")).not.toBeInTheDocument();
  });

  it("hands focus back to the composer when a card it held goes away", async () => {
    const client = fakeClient(waitingApproval({}));

    renderWithAssistant(<AssistantPanel />, client);

    const approve = await screen.findByRole("button", { name: "Do it" });

    act(() => approve.focus());
    fireEvent.click(approve);

    expect(client.answered).toEqual([{ approved: true }]);
    await vi.waitFor(() => expect(screen.getByRole("textbox")).toHaveFocus());
  });
});

describe("a card that waits", () => {
  it("leaves the cursor in the composer, where words answer it too", () => {
    const client = fakeClient({ messages: [{ role: "user", parts: [{ type: "text", text: "save it" }] }] });

    renderWithAssistant(<AssistantPanel />, client);
    act(() => screen.getByRole("textbox").focus());
    act(() => client.setState(waitingApproval({})));

    expect(screen.getByRole("region")).toBeInTheDocument();
    expect(screen.getByRole("textbox")).toHaveFocus();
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
      expect(Object.keys(locale.serverErrors).toSorted()).toEqual(Object.keys(en.serverErrors).toSorted());
    }
  });
});
