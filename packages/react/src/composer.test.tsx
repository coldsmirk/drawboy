import type { QueuedMessage } from "@coldsmirk/drawboy-core";

import { act, fireEvent, screen, waitFor } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it } from "vitest";

import { Composer } from "./composer";
import { fakeClient, FLASH, PRO, renderWithAssistant, STATUS } from "./testing";

function input(): HTMLTextAreaElement {
  return screen.getByRole("textbox");
}

function gif(name: string): File {
  return new File(["GIF89a"], name, { type: "image/gif" });
}

function type(text: string): void {
  fireEvent.change(input(), { target: { value: text } });
}

describe("Composer", () => {
  it("sends on Enter and clears the draft", () => {
    const client = fakeClient();

    renderWithAssistant(<Composer />, client);
    type("hello");
    fireEvent.keyDown(input(), { key: "Enter" });

    expect(client.sent).toEqual(["hello"]);
    expect(input()).toHaveValue("");
  });

  it("never sends an IME confirmation", () => {
    const client = fakeClient();

    renderWithAssistant(<Composer />, client);
    type("你好");
    fireEvent.keyDown(input(), { key: "Enter", isComposing: true });

    expect(client.sent).toEqual([]);
  });

  it("offers stop while a reply runs, and queues what is sent meanwhile", () => {
    const client = fakeClient({ status: "streaming" });

    renderWithAssistant(<Composer />, client);

    expect(screen.getByRole("button", { name: "Stop generating" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Send when this reply ends" })).not.toBeInTheDocument();

    type("next");
    fireEvent.click(screen.getByRole("button", { name: "Send when this reply ends" }));

    expect(client.sent).toEqual(["next"]);
  });

  it("hands queued messages back to the input when stopped", async () => {
    const queued: QueuedMessage[] = [
      {
        id: "q1",
        text: "first",
        options: {}
      },
      {
        id: "q2",
        text: "second",
        options: {}
      }
    ];
    const client = fakeClient({ status: "streaming", queue: queued });

    renderWithAssistant(<Composer />, client);

    expect(screen.getByText("first")).toBeInTheDocument();
    type("typed meanwhile");
    fireEvent.click(screen.getByRole("button", { name: "Stop generating" }));

    await waitFor(() => expect(input()).toHaveValue("first\nsecond\ntyped meanwhile"));
  });

  it("puts a send the client handed back ahead of what was typed since", async () => {
    const client = fakeClient();

    renderWithAssistant(<Composer />, client);
    type("typed meanwhile");
    act(() => client.setState({
      handedBack: [
        {
          id: "m1",
          text: "never landed",
          options: {}
        }
      ]
    }));

    await waitFor(() => expect(input()).toHaveValue("never landed\ntyped meanwhile"));
    expect(client.getState().handedBack).toEqual([]);
  });

  it("removes a queued message", () => {
    const client = fakeClient({
      status: "streaming",
      queue: [
        {
          id: "q1",
          text: "later",
          options: {}
        }
      ]
    });

    renderWithAssistant(<Composer />, client);
    fireEvent.click(screen.getByRole("button", { name: "Remove queued message" }));

    expect(client.getState().queue).toEqual([]);
  });

  it("holds a message to the server's length limit", async () => {
    const client = fakeClient({}, { ...STATUS, limits: { ...STATUS.limits, max_message_chars: 5 } });

    renderWithAssistant(<Composer />, client);
    type("too long");

    expect(await screen.findByText(/The message is 8 characters long; the limit is 5/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(client.sent).toEqual([]);
  });

  it("holds overlapping image intakes to the server's count limit together", async () => {
    const client = fakeClient({}, {
      ...STATUS,
      models: [{ ...PRO, vision: true }],
      limits: { ...STATUS.limits, max_attachments: 2 }
    });

    renderWithAssistant(<Composer />, client);
    await screen.findByPlaceholderText(/paste or drop images/);

    const zone = document.querySelector(".drawboy-composer-zone") as HTMLElement;

    // Two drops before either finishes encoding: each must count the other's images.
    fireEvent.drop(zone, { dataTransfer: { files: [gif("a.gif"), gif("b.gif")], types: ["Files"] } });
    fireEvent.drop(zone, { dataTransfer: { files: [gif("c.gif"), gif("d.gif")], types: ["Files"] } });

    expect(await screen.findByText("At most 2 images per message.")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Remove image" })).toHaveLength(2);
  });

  it("says so when the model does not accept a pasted image", async () => {
    const client = fakeClient();

    renderWithAssistant(<Composer />, client);
    await screen.findByPlaceholderText(/Ask something/);

    const image = new File(["x"], "shot.png", { type: "image/png" });

    fireEvent.paste(input(), {
      clipboardData: {
        files: [image],
        getData: () => ""
      }
    });

    expect(await screen.findByText("The current model does not accept images.")).toBeInTheDocument();
  });

  it("holds images the model picked after them cannot read", async () => {
    const client = fakeClient({}, { ...STATUS, models: [PRO, FLASH] });

    renderWithAssistant(<Composer />, client);
    await screen.findByPlaceholderText(/Ask something/);
    act(() => client.selectModel(FLASH.id));

    const zone = document.querySelector(".drawboy-composer-zone") as HTMLElement;

    fireEvent.drop(zone, { dataTransfer: { files: [gif("a.gif")], types: ["Files"] } });
    expect(await screen.findByRole("button", { name: "Remove image" })).toBeInTheDocument();

    // Back to a model that reads no images: the image stays, the send waits.
    act(() => client.selectModel(null));
    expect(await screen.findByText("The current model does not accept images.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Remove image" }));
    type("fine");
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(client.sent).toEqual(["fine"]);
  });
});
