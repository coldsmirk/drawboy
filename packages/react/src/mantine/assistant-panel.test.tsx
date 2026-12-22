import type { ModelChoice } from "@coldsmirk/drawboy-core";

import { currentModel, TransportError } from "@coldsmirk/drawboy-core";
import { Modal } from "@mantine/core";
import { act, fireEvent, screen } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { en, zhCN } from "../locales";
import { AssistantDrawer, AssistantPanel } from "./assistant-panel";
import { ImageThumb } from "./image-thumb";
import { ModelPicker } from "./model-picker";
import { fakeClient, FLASH, PRO, renderWithAssistant, STATUS, waitingApproval } from "./testing";

describe("AssistantPanel", () => {
  it("reads the server's status and names the model, with nothing to pick among one", async () => {
    const client = fakeClient();

    renderWithAssistant(<AssistantPanel />, client);

    expect(await screen.findByText("deepseek-v4-pro")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Choose a model/ })).not.toBeInTheDocument();
  });

  it("keeps an Escape pressed in it, or in a dialog it opened, from the host's dialog beneath", async () => {
    const hostClosed = vi.fn();

    renderWithAssistant(
      <>
        <Modal opened title="Host editor" onClose={hostClosed}>
          <input aria-label="Host field" />
        </Modal>

        <AssistantPanel headerActions={<ImageThumb alt="Shot" src="data:image/png;base64,iVBORw0KGgo=" />} />
      </>,
      fakeClient()
    );

    const composer = screen.getByPlaceholderText(en.composerPlaceholder);

    act(() => composer.focus());
    fireEvent.keyDown(composer, { key: "Escape" });

    fireEvent.click(screen.getByRole("button", { name: "Shot" }));
    await vi.waitFor(() => expect(screen.getAllByRole("dialog")).toHaveLength(2));

    const opened = screen.getAllByRole("dialog").at(-1)!;

    act(() => opened.focus());
    fireEvent.keyDown(opened, { key: "Escape" });

    await vi.waitFor(() => expect(screen.getAllByRole("dialog")).toHaveLength(1));
    expect(hostClosed).not.toHaveBeenCalled();

    // The host's own Escape still closes its dialog.
    const field = screen.getByLabelText("Host field");

    act(() => field.focus());
    fireEvent.keyDown(field, { key: "Escape" });
    expect(hostClosed).toHaveBeenCalledOnce();
  });

  it("lets the user pick among the models on offer", async () => {
    const client = fakeClient({}, { ...STATUS, models: [PRO, FLASH] });

    renderWithAssistant(<AssistantPanel />, client);
    fireEvent.click(await screen.findByRole("button", { name: "Choose a model (now deepseek-v4-pro)" }));

    const options = await screen.findAllByRole("menuitemradio");

    expect(options.map(option => option.textContent)).toEqual(["deepseek-v4-proDefault", "V4 Flash"]);
    expect(options[0]).toHaveAttribute("aria-checked", "true");

    fireEvent.click(screen.getByRole("menuitemradio", { name: /V4 Flash/ }));

    expect(currentModel(client.getState())).toBe(FLASH);
    expect(await screen.findByRole("button", { name: "Choose a model (now V4 Flash)" })).toBeInTheDocument();
  });

  it("says whose a model is where more than one provider's are on offer", async () => {
    const elsewhere: ModelChoice = {
      ...PRO,
      id: "hosted/deepseek-v4-pro",
      provider: "hosted",
      provider_label: "Our own server"
    };

    renderWithAssistant(<AssistantPanel />, fakeClient({}, { ...STATUS, models: [PRO, elsewhere] }));
    fireEvent.click(await screen.findByRole("button", { name: /Choose a model/ }));

    const options = await screen.findAllByRole("menuitemradio");

    expect(options.map(option => option.textContent)).toEqual(["deepseek-v4-proDeepSeekDefault", "deepseek-v4-proOur own server"]);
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

  it("shows the client's error with the host's own words for its refusal, until dismissed", () => {
    const client = fakeClient({
      error: { code: "send_rejected", cause: new TransportError(429, "over_plan", "Your plan's messages for today are used up.") }
    });

    renderWithAssistant(<AssistantPanel />, client);

    expect(screen.getByText("The message was not sent.")).toBeInTheDocument();
    expect(screen.getByText("Your plan's messages for today are used up.")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText("The message was not sent.")).not.toBeInTheDocument();
  });

  it("says a refusal it knows by code in the locale's words, not the server's", () => {
    const client = fakeClient({
      error: { code: "send_rejected", cause: new TransportError(503, "not_configured", "the assistant is not configured") }
    });

    renderWithAssistant(<AssistantPanel />, client);

    expect(screen.getByText("The assistant is off, or no model is configured for it.")).toBeInTheDocument();
    expect(screen.queryByText("the assistant is not configured")).not.toBeInTheDocument();
  });

  it("keeps what a gateway answered to itself", () => {
    const client = fakeClient({ error: { code: "send_rejected", cause: new TransportError(502, null, "<html>Bad Gateway</html>") } });

    renderWithAssistant(<AssistantPanel />, client);

    expect(screen.getByText("The message was not sent.")).toBeInTheDocument();
    expect(document.body).not.toHaveTextContent("Bad Gateway");
  });

  it("draws the host's toolbar in place of its own, and its own given back", async () => {
    const client = fakeClient();
    const { rerender } = renderWithAssistant(<AssistantPanel toolbar={<button type="button">This page</button>} />, client);

    expect(screen.getByRole("button", { name: "This page" })).toBeInTheDocument();
    expect(screen.queryByText("deepseek-v4-pro")).not.toBeInTheDocument();

    rerender(<AssistantPanel toolbar={<ModelPicker />} />);
    expect(await screen.findByText("deepseek-v4-pro")).toBeInTheDocument();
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

  it("leaves errors to a host that tells of them itself", () => {
    const client = fakeClient({ error: { code: "delete_failed" } });

    renderWithAssistant(<AssistantPanel showErrors={false} />, client);

    expect(screen.queryByText("The conversation could not be deleted.")).not.toBeInTheDocument();
  });

  it("hands focus back to the composer when a card it held goes away", async () => {
    const client = fakeClient(waitingApproval({}));

    renderWithAssistant(<AssistantPanel />, client);

    const approve = await screen.findByRole("button", { name: "Approve" });

    act(() => approve.focus());
    fireEvent.click(approve);

    expect(client.answered).toEqual([{ id: "i1", answer: { approved: true } }]);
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
        ...Object.values(locale.errors),
        ...Object.values(locale.toolStates),
        ...Object.values(locale.failureClasses),
        ...Object.values(locale.unsavedTurns),
        ...Object.values(locale.compactionSeams)
      ];

      expect(texts.every(text => text.trim() !== "")).toBe(true);
      expect(Object.keys(locale.notices).toSorted()).toEqual(Object.keys(en.notices).toSorted());
      expect(Object.keys(locale.serverErrors).toSorted()).toEqual(Object.keys(en.serverErrors).toSorted());
    }
  });
});
