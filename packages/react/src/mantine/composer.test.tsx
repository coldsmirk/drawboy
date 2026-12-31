import type { QueuedMessage } from "@coldsmirk/drawboy-core";

import { act, fireEvent, screen, waitFor } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { useFocusComposer } from "../composer-focus";
import { Composer } from "./composer";
import { fakeClient, FLASH, PRO, renderWithAssistant, STATUS, waitingApproval } from "./testing";

function input(): HTMLTextAreaElement {
  return screen.getByRole("textbox");
}

function gif(name: string): File {
  return new File(["GIF89a"], name, { type: "image/gif" });
}

function type(text: string): void {
  fireEvent.change(input(), { target: { value: text } });
}

// A host's own way to the box.
function Ask() {
  const focusComposer = useFocusComposer();

  return <button type="button" onClick={focusComposer}>Ask</button>;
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

  it("shows what the client puts back into the draft, ahead of what was typed since", () => {
    const client = fakeClient();

    renderWithAssistant(<Composer />, client);
    type("typed meanwhile");
    act(() => client.setDraft(draft => {
      return { ...draft, text: `never landed\n${draft.text}` };
    }));

    expect(input()).toHaveValue("never landed\ntyped meanwhile");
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
    await screen.findByRole("button", { name: "Attach image" });

    const zone = document.querySelector(".drawboy-composer-zone") as HTMLElement;

    // Two drops before either finishes encoding: each must count the other's images.
    fireEvent.drop(zone, { dataTransfer: { files: [gif("a.gif"), gif("b.gif")], types: ["Files"] } });
    fireEvent.drop(zone, { dataTransfer: { files: [gif("c.gif"), gif("d.gif")], types: ["Files"] } });

    expect(await screen.findByText("At most 2 images per message.")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Remove image" })).toHaveLength(2);
  });

  it("asks the host before images come in, whichever way they come", async () => {
    const client = fakeClient({}, { ...STATUS, models: [{ ...PRO, vision: true }] });
    const answers = Promise.withResolvers<boolean>();
    const confirmImages = vi.fn((_files: File[]) => answers.promise);

    renderWithAssistant(<Composer confirmImages={confirmImages} />, client);
    await screen.findByRole("button", { name: "Attach image" });

    const [dropped, pasted, picked] = [gif("dropped.gif"), gif("pasted.gif"), gif("picked.gif")];
    const zone = document.querySelector(".drawboy-composer-zone") as HTMLElement;

    fireEvent.drop(zone, { dataTransfer: { files: [dropped], types: ["Files"] } });
    fireEvent.paste(input(), { clipboardData: { files: [pasted], getData: () => "" } });
    fireEvent.change(zone.querySelector("input[type=file]") as HTMLElement, { target: { files: [picked] } });

    expect(confirmImages.mock.calls).toEqual([[[dropped]], [[pasted]], [[picked]]]);
    expect(client.getState().draft.attachments).toEqual([]);

    answers.resolve(true);
    await waitFor(() => expect(client.getState().draft.attachments).toHaveLength(3));
  });

  it("leaves out the images its host does not confirm", async () => {
    const client = fakeClient({}, { ...STATUS, models: [{ ...PRO, vision: true }] });
    const asked = vi.fn();

    renderWithAssistant(
      <Composer
        confirmImages={files => {
          asked(files.length);

          return files.length === 1;
        }}
      />,
      client
    );
    await screen.findByRole("button", { name: "Attach image" });

    const zone = document.querySelector(".drawboy-composer-zone") as HTMLElement;

    fireEvent.drop(zone, { dataTransfer: { files: [gif("a.gif"), gif("b.gif")], types: ["Files"] } });
    fireEvent.drop(zone, { dataTransfer: { files: [gif("c.gif")], types: ["Files"] } });

    await waitFor(() => expect(client.getState().draft.attachments).toHaveLength(1));
    expect(asked.mock.calls).toEqual([[2], [1]]);
  });

  it("says so when the model does not accept a pasted image", async () => {
    const client = fakeClient();

    renderWithAssistant(<Composer />, client);
    await vi.waitFor(() => expect(client.getState().assistant).not.toBeNull());

    const image = new File(["x"], "shot.png", { type: "image/png" });

    fireEvent.paste(input(), {
      clipboardData: {
        files: [image],
        getData: () => ""
      }
    });

    expect(await screen.findByText("The current model does not accept images.")).toBeInTheDocument();
  });

  it("offers no images where the assistant takes none, and says so of one that is dropped", async () => {
    const client = fakeClient({}, {
      ...STATUS,
      models: [{ ...PRO, vision: true }],
      limits: { ...STATUS.limits, max_attachments: 0 }
    });

    renderWithAssistant(<Composer />, client);
    await vi.waitFor(() => expect(client.getState().assistant).not.toBeNull());

    expect(screen.queryByRole("button", { name: "Attach image" })).not.toBeInTheDocument();

    const zone = document.querySelector(".drawboy-composer-zone") as HTMLElement;

    fireEvent.drop(zone, { dataTransfer: { files: [gif("a.gif")], types: ["Files"] } });

    expect(await screen.findByText("Images are not accepted here.")).toBeInTheDocument();
    expect(client.getState().draft.attachments).toEqual([]);
  });

  it("holds images the model picked after them cannot read", async () => {
    const client = fakeClient({}, { ...STATUS, models: [PRO, FLASH] });

    renderWithAssistant(<Composer />, client);
    await vi.waitFor(() => expect(client.getState().assistant).not.toBeNull());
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

  it("holds images that came back into the draft past the count or the bytes, and says which", () => {
    const status = {
      ...STATUS,
      models: [FLASH],
      default_model: FLASH.id
    };
    const image = { media_type: "image/png", data: "iVBORw0KGgo=" };
    const client = fakeClient({ assistant: status, draft: { text: "", attachments: Array.from({ length: 9 }, () => image) } }, status);

    renderWithAssistant(<Composer />, client);
    expect(screen.getByRole("status")).toHaveTextContent("At most 8 images per message.");
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(client.sent).toEqual([]);

    act(() => client.setDraft({ text: "", attachments: [{ ...image, data: "A".repeat(6 * 1024 * 1024) }] }));
    expect(screen.getByRole("status")).toHaveTextContent("An image is larger than 4 MB even after downscaling.");
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
  });

  it("says what the host has it say, and sends with the host's context", () => {
    const client = fakeClient();

    renderWithAssistant(<Composer placeholder="Ask about leave" />, client, { getContext: () => "the leave page" });
    expect(input()).toHaveAttribute("placeholder", "Ask about leave");
    type("hello");
    fireEvent.keyDown(input(), { key: "Enter" });

    expect(client.contexts).toEqual(["the leave page"]);
  });

  it("says that words answer an approval that waits, and sends them as that", () => {
    const client = fakeClient(waitingApproval({ title: "milk" }));

    renderWithAssistant(<Composer placeholder="Ask about leave" />, client);
    expect(input()).toHaveAttribute("placeholder", "To change it, say what you want instead");
    type("Call it Shopping");
    fireEvent.click(screen.getByRole("button", { name: "Decline, and say this instead" }));

    expect(client.sent).toEqual(["Call it Shopping"]);
    expect(input()).toHaveValue("");
  });

  it("holds the words of a denial to the server's limit on an answer", async () => {
    const client = fakeClient(waitingApproval({}), { ...STATUS, limits: { ...STATUS.limits, max_answer_bytes: 60 } });

    renderWithAssistant(<Composer />, client);
    type("改成三天，".repeat(5));

    expect(await screen.findByText(/Too long to answer the confirmation with \(\d+ of 60 bytes\)/)).toBeInTheDocument();
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(client.sent).toEqual([]);
  });

  it("gives the cursor to a host that asks, once it stands where it does not yet", () => {
    const { rerender } = renderWithAssistant(<Ask />, fakeClient());

    fireEvent.click(screen.getByRole("button", { name: "Ask" }));
    rerender(
      <>
        <Ask />
        <Composer />
      </>
    );
    expect(input()).toHaveFocus();

    act(() => screen.getByRole("button", { name: "Ask" }).focus());
    fireEvent.click(screen.getByRole("button", { name: "Ask" }));
    expect(input()).toHaveFocus();
  });

  it("says nothing of an answer where an image goes with the words, which none carries", async () => {
    const client = fakeClient({
      ...waitingApproval({ title: "milk" }),
      assistant: {
        ...STATUS,
        models: [FLASH],
        default_model: FLASH.id
      },
      draft: { text: "", attachments: [{ media_type: "image/png", data: "iVBORw0KGgo=" }] }
    }, {
      ...STATUS,
      models: [FLASH],
      default_model: FLASH.id
    });
    const { container } = renderWithAssistant(<Composer placeholder="Ask about leave" />, client);

    await vi.waitFor(() => expect(input()).toHaveAttribute("placeholder", "Ask about leave"));
    expect(container.querySelector(".drawboy-chip-image")).toHaveAttribute("src", "data:image/png;base64,iVBORw0KGgo=");
  });

  it("takes words a host puts in the box, unsent", () => {
    const client = fakeClient();

    client.setDraft({ text: "Add a field to the branch", attachments: [] });
    renderWithAssistant(<Composer />, client);

    expect(input()).toHaveValue("Add a field to the branch");
    expect(client.sent).toEqual([]);
  });

  it("keeps what is typed though it leaves the page, as a view that closes does", () => {
    const client = fakeClient();
    const { unmount } = renderWithAssistant(<Composer />, client);

    type("half a thought");
    unmount();
    renderWithAssistant(<Composer />, client);

    expect(input()).toHaveValue("half a thought");
  });

  it("hands the host's own keys to the host first, and leaves one it took alone", () => {
    const client = fakeClient();

    renderWithAssistant(
      <Composer
        textareaProps={{
          "aria-label": "Message",
          "data-autofocus": true,
          onKeyDown: event => {
            if (event.key === "Enter" && event.currentTarget.value.startsWith("/")) {
              event.preventDefault();
            }
          }
        }}
      />,
      client
    );
    expect(input()).toHaveAttribute("data-autofocus", "true");
    type("/notes");
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Message" }), { key: "Enter" });
    expect(client.sent).toEqual([]);

    type("hello");
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(client.sent).toEqual(["hello"]);
  });
});
