import type { AdminClient, ConfigResponse, ProviderConfig } from "@coldsmirk/drawboy-core";

import { fireEvent, screen } from "@testing-library/react";
import { useState } from "react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { zhCN } from "../locales";
import { ModelPicker } from "./model-picker";
import { ModelSwitcher } from "./model-switcher";
import { fakeClient, FLASH, PRO, renderWithAssistant, STATUS } from "./testing";

function provider(id: string, label: string, more: Partial<ProviderConfig> = {}): ProviderConfig {
  return {
    id,
    kind: "openai_compatible",
    label,
    model: "qwen3-32b",
    base_url: "",
    context_window: null,
    vision: false,
    reasoning_effort: null,
    has_api_key: true,
    missing: null,
    profile: {
      window: 32_768,
      supports_vision: false,
      vision_declared: false,
      reasoning: false,
      source: "default"
    },
    ...more
  };
}

// Two servers of one kind, and one that lacks its endpoint.
const CONFIG: ConfigResponse = {
  kinds: [],
  enabled: true,
  active: "office",
  providers: [provider("office", "Office server"), provider("lab", "Lab server"), provider("new", "New server", { missing: "endpoint" })],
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

// An operator's toolbar, composed of the two.
function OperatorsPicker({ admin }: { admin: AdminClient }) {
  const [opened, setOpened] = useState(false);

  return (
    <>
      <ModelPicker onSwitchDefault={() => setOpened(true)} />

      <ModelSwitcher
        admin={admin}
        opened={opened}
        settingsLink={<a href="#settings">Providers</a>}
        onClose={() => setOpened(false)}
      />
    </>
  );
}

describe("ModelSwitcher", () => {
  it("switches the default between providers of one kind, each under its own name", async () => {
    const client = fakeClient();
    const admin = adminClient();
    const refresh = vi.spyOn(client, "refreshStatus");

    renderWithAssistant(<OperatorsPicker admin={admin} />, client);
    fireEvent.click(await screen.findByRole("button", { name: /Default model/ }));
    fireEvent.click(await screen.findByText("Lab server"));

    await vi.waitFor(() => expect(admin.switched).toEqual(["lab"]));
    // Once as the provider mounts, and once more for the switch.
    await vi.waitFor(() => expect(refresh).toHaveBeenCalledTimes(2));
  });

  it("says that it reads, that it could not, and that nothing is set up, each for itself", async () => {
    const { promise: config, reject } = Promise.withResolvers<ConfigResponse>();
    const none = "No providers configured yet.";
    const admin = { ...adminClient(), fetchConfig: () => config };

    renderWithAssistant(<OperatorsPicker admin={admin} />, fakeClient());
    fireEvent.click(await screen.findByRole("button", { name: /Default model/ }));
    expect(await screen.findByRole("status", { name: "Reading the providers…" })).toBeInTheDocument();
    expect(screen.queryByText(none)).not.toBeInTheDocument();

    reject(new Error("bad gateway"));
    expect(await screen.findByText("The providers could not be read.")).toBeInTheDocument();
    expect(screen.queryByRole("status", { name: "Reading the providers…" })).not.toBeInTheDocument();
    expect(screen.queryByText(none)).not.toBeInTheDocument();

    // Opened again, it reads again.
    admin.fetchConfig = () => Promise.resolve({
      ...CONFIG,
      active: null,
      providers: []
    });
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    fireEvent.click(await screen.findByRole("button", { name: /Default model/ }));
    expect(await screen.findByText(none)).toBeInTheDocument();
  });

  it("stays open for another pick where the switch was refused, and says that alone", async () => {
    const client = fakeClient();
    const admin = { ...adminClient(), setState: unused };
    const refresh = vi.spyOn(client, "refreshStatus");

    renderWithAssistant(<OperatorsPicker admin={admin} />, client);
    fireEvent.click(await screen.findByRole("button", { name: /Default model/ }));
    fireEvent.click(await screen.findByText("Lab server"));

    expect(await screen.findByText("The default model could not be changed.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /Office server/ })).toBeEnabled();
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  it("marks a configuration that cannot run with what it lacks, and offers no switch to it", async () => {
    const admin = adminClient();

    renderWithAssistant(<OperatorsPicker admin={admin} />, fakeClient(), { locale: zhCN });
    fireEvent.click(await screen.findByRole("button", { name: /默认模型/ }));
    expect(await screen.findByText("需配置地址")).toBeInTheDocument();
    fireEvent.click(screen.getByText("New server"));
    expect(admin.switched).toEqual([]);
  });

  it("closes as the host's settings link is followed", async () => {
    renderWithAssistant(<OperatorsPicker admin={adminClient()} />, fakeClient());
    fireEvent.click(await screen.findByRole("button", { name: /Default model/ }));
    fireEvent.click(await screen.findByRole("link", { name: "Providers" }));

    await vi.waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("is a line of the picker's where the user has models to pick among", async () => {
    renderWithAssistant(<OperatorsPicker admin={adminClient()} />, fakeClient({}, { ...STATUS, models: [PRO, FLASH] }));
    fireEvent.click(await screen.findByRole("button", { name: /Choose a model/ }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Change the default model…" }));

    expect(await screen.findByText("Office server")).toBeInTheDocument();
  });
});
