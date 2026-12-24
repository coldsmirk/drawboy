// Six hosts, each written as one would write it: over the real client and the frames of the wire,
// by the few lines it needs. They are the measure of what the entries offer — where one comes out ugly,
// it is the entry that is wrong.

import type { Frame, ToolPart, UiMessage } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import type { ToolCardProps } from "../faces";

import { createAssistantClient, PROTOCOL_HEADER, PROTOCOL_VERSION } from "@coldsmirk/drawboy-core";
import { MantineProvider } from "@mantine/core";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";

import "@testing-library/jest-dom/vitest";

import { describe, expect, it, vi } from "vitest";

import { messageFences, shownMessage } from "../fences";
import {
  AssistantProvider,
  messageText,
  ToolOutcome,
  ToolSaid,
  transcriptBlocks,
  turnEndWords,
  useAssistant,
  useAssistantSelector,
  useAssistantUi,
  useSend,
  useSubmitDraft,
  useToolLabel,
  useWaitingCard
} from "../index";
import { Actions, AssistantPanel, ToolJson } from "./index";

const HEADERS = { [PROTOCOL_HEADER]: String(PROTOCOL_VERSION) };

const FINISH: Frame = { type: "finish", reason: "stop" };

function call(id: string, name: string, input: unknown): Frame[] {
  return [
    {
      type: "tool_input_start",
      tool_call_id: id,
      name
    },
    {
      type: "tool_input_available",
      tool_call_id: id,
      name,
      input
    }
  ];
}

function prose(text: string): Frame[] {
  return [
    { type: "text_start", id: "t1" },
    {
      type: "text_delta",
      id: "t1",
      delta: text
    },
    { type: "text_end", id: "t1" }
  ];
}

// A server of one turn: what it streams once a message is sent, and what is posted to its cards.
function server() {
  const posted: Array<{ path: string; body: unknown }> = [];
  let stream: ReadableStreamDefaultController<Uint8Array> | undefined;
  let pushed = 0;
  let read = 0;

  function push(...frames: Frame[]): void {
    pushed += frames.length;

    for (const frame of frames) {
      stream?.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(frame)}\n\n`));
    }
  }

  const client = createAssistantClient({
    transport: (path, { body }) => {
      if (path === "/chat") {
        const { session_id: session, message_id: message } = body as { session_id: string; message_id: string };
        const reply = new ReadableStream<Uint8Array>({
          start: controller => {
            stream = controller;
            push({
              type: "turn_start",
              session_id: session,
              message_id: message,
              position: 0
            }, { type: "step_start" });
          }
        });

        return Promise.resolve(new Response(reply, { headers: { ...HEADERS, "content-type": "text/event-stream" } }));
      }

      if (path.includes("/interactions/")) {
        posted.push({ path, body });

        return Promise.resolve(Response.json({ delivery: "delivered" }, { headers: HEADERS }));
      }

      return Promise.resolve(Response.json({
        enabled: true,
        models: [],
        default_model: null,
        limits: {
          max_message_chars: 1000,
          max_attachments: 1,
          max_attachment_bytes: 1000,
          max_answer_bytes: 1000
        }
      }, { headers: HEADERS }));
    }
  });

  client.subscribeFrames(({ kind }) => {
    read += kind === "frame" ? 1 : 0;
  });

  return {
    client,
    posted,
    // Resolves as the client has read them all.
    say: async (...frames: Frame[]): Promise<void> => {
      push(...frames);
      await waitFor(() => expect(read).toBe(pushed));
    }
  };
}

type Server = ReturnType<typeof server>;

async function ask({ client }: Server, text: string): Promise<void> {
  await act(async () => {
    await client.send(text);
  });
}

describe("a developer's tool", () => {
  it("gives every call a line of its own, opening onto what went over the wire", async () => {
    const host = server();

    render(
      <MantineProvider env="test">
        <AssistantProvider client={host.client} defaultTool={{ display: "standalone", detail: ToolJson }}>
          <AssistantPanel />
        </AssistantProvider>
      </MantineProvider>
    );
    await ask(host, "Fix the build");
    await host.say(...call("c1", "read_file", { path: "main.rs" }), {
      type: "tool_output_available",
      tool_call_id: "c1",
      name: "read_file",
      output: { lines: 42 }
    }, ...call("c2", "run_tests", {}));

    fireEvent.click(screen.getByRole("button", { name: /read_file/ }));
    expect(await screen.findByText("Result")).toBeInTheDocument();
    expect(document.body).toHaveTextContent("\"lines\": 42");
    expect(screen.getByRole("button", { name: /run_tests\s*Running/ })).toBeInTheDocument();
  });
});

function RefundCard({ call: refund, waiting }: ToolCardProps) {
  const { order, amount } = refund.input as { order: string; amount: string };

  return (
    <section aria-label="Refund">
      <p>{`${amount} back for order ${order}`}</p>
      <button disabled={waiting.answering} type="button" onClick={() => void waiting.answer({ approved: true })}>Refund</button>
    </section>
  );
}

describe("a support desk", () => {
  it("shows its readers the answer and the one card they decide on, and nothing of how", async () => {
    const host = server();

    render(
      <MantineProvider env="test">
        <AssistantProvider
          client={host.client}
          defaultTool={{ display: "hidden" }}
          showReasoning={false}
          tools={{ refund: { label: "Refund", card: RefundCard } }}
        >
          <AssistantPanel />
        </AssistantProvider>
      </MantineProvider>
    );
    await ask(host, "My parcel broke");
    await host.say(
      { type: "reasoning_start", id: "r1" },
      {
        type: "reasoning_delta",
        id: "r1",
        delta: "The policy allows it."
      },
      { type: "reasoning_end", id: "r1" },
      ...call("c1", "find_order", { id: "A-7" })
    );
    expect(document.body).not.toHaveTextContent(/find_order|policy/);
    expect(screen.getByText("Thinking…")).toBeInTheDocument();

    const refund = { order: "A-7", amount: "€20" };

    await host.say({
      type: "tool_output_available",
      tool_call_id: "c1",
      name: "find_order",
      output: {}
    }, ...call("c2", "refund", refund), {
      type: "interaction_request",
      tool_call_id: "c2",
      name: "refund",
      interaction: {
        id: "i1",
        kind: "approval",
        input: refund
      }
    });
    expect(screen.getByText("€20 back for order A-7")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Refund" }));
    await vi.waitFor(() => expect(host.posted).toEqual([{ path: expect.stringMatching(/\/interactions\/i1$/), body: { approved: true } }]));

    await host.say({
      type: "interaction_resolved",
      tool_call_id: "c2",
      interaction_id: "i1",
      answer: { approved: true }
    }, {
      type: "tool_output_available",
      tool_call_id: "c2",
      name: "refund",
      output: {}
    });
    expect(screen.queryByRole("region", { name: "Refund" })).not.toBeInTheDocument();
    expect(screen.getByText("Done")).toBeInTheDocument();
  });
});

function PlainCall({ call: made }: { call: ToolPart }) {
  const waiting = useWaitingCard(made);
  const { label } = useToolLabel(made);

  return waiting
    ? (
        <fieldset disabled={waiting.answering}>
          <legend>{label}</legend>
          <button type="button" onClick={() => void waiting.answer({ approved: false })}>No</button>
          <button type="button" onClick={() => void waiting.answer({ approved: true })}>Yes</button>
        </fieldset>
      )
    : (
        <p>
          <ToolSaid call={made} />
          <ToolOutcome call={made} />
        </p>
      );
}

function PlainMessage({ message }: { message: Extract<UiMessage, { role: "assistant" }> }): ReactNode {
  const ui = useAssistantUi();

  return transcriptBlocks(shownMessage(message, ui).parts, ui).map(block => {
    if (block.kind === "activity") {
      return block.steps.map(step => step.part.type === "tool" ? <PlainCall key={step.key} call={step.part} /> : null);
    }

    switch (block.part.type) {
      case "tool": {
        return <PlainCall key={block.key} call={block.part} />;
      }

      case "text": {
        return <p key={block.key}>{block.part.text}</p>;
      }

      case "error": {
        return <p key={block.key}>{turnEndWords(block.part, ui.locale)}</p>;
      }

      case "notice": {
        return <p key={block.key}>{turnEndWords(block.part, ui.locale)}</p>;
      }

      default: {
        return null;
      }
    }
  });
}

function PlainPanel() {
  const client = useAssistant();
  const submitDraft = useSubmitDraft();
  const messages = useAssistantSelector(state => state.messages);
  const text = useAssistantSelector(state => state.draft.text);

  return (
    <form
      onSubmit={event => {
        event.preventDefault();
        void submitDraft();
      }}
    >
      {messages.map((message, index) => message.role === "assistant" ? <PlainMessage key={index} message={message} /> : null)}
      <input aria-label="Message" value={text} onChange={event => client.setDraft(draft => { return { ...draft, text: event.target.value }; })} />
      <button type="submit">Send</button>
    </form>
  );
}

describe("a panel without Mantine", () => {
  it("draws the conversation, asks, and answers a card with the user's words", async () => {
    const host = server();

    render(
      <AssistantProvider client={host.client} fenceRenderers={{ sources: "hidden" }} tools={{ save_note: { label: "Save the note" } }}>
        <PlainPanel />
      </AssistantProvider>
    );
    fireEvent.change(screen.getByLabelText("Message"), { target: { value: "Save it" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await vi.waitFor(() => expect(host.client.getState().status).toBe("streaming"));
    await host.say(...call("c1", "find_notes", { title: "Milk" }), {
      type: "tool_output_available",
      tool_call_id: "c1",
      name: "find_notes",
      output: []
    }, ...prose("One moment.\n\n```sources\nnote 7\n```"), ...call("c2", "save_note", {}), {
      type: "interaction_request",
      tool_call_id: "c2",
      name: "save_note",
      interaction: {
        id: "i1",
        kind: "approval",
        input: {}
      }
    });

    expect(screen.getByText("find_notes Milk")).toBeInTheDocument();
    expect(screen.getByText("One moment.")).toBeInTheDocument();
    expect(screen.getByRole("group", { name: "Save the note" })).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("Message"), { target: { value: "Call it Shopping" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    await vi.waitFor(() => expect(host.posted).toEqual([{ path: expect.stringMatching(/\/interactions\/i1$/), body: { approved: false, reason: "Call it Shopping" } }]));
  });
});

describe("a view without React", () => {
  it("is the client's state drawn, its draft written, and submitDraft", async () => {
    const host = server();
    const { client } = host;
    const log = document.createElement("output");
    const box = document.createElement("textarea");

    client.subscribe(() => {
      const { messages, draft } = client.getState();

      log.textContent = messages.map(message => messageText(message)).join("");
      box.value = draft.text;
    });
    box.addEventListener("input", () => {
      client.setDraft(draft => {
        return { ...draft, text: box.value };
      });
    });
    box.addEventListener("keydown", event => {
      if (event.key === "Enter") {
        void client.submitDraft();
      }
    });

    fireEvent.input(box, { target: { value: "Hello" } });
    fireEvent.keyDown(box, { key: "Enter" });
    await vi.waitFor(() => expect(client.getState().status).toBe("streaming"));
    await host.say(...prose("Hello yourself."));

    expect(log).toHaveTextContent("Hello yourself.");
    expect(box).toHaveValue("");
  });
});

describe("a face for a tool made at run time", () => {
  it("is the default's, reading what the host knows of the tool by its name", async () => {
    const host = server();
    // What the host learned of its plugins as they were installed.
    const plugins = new Map([["plugin_7", { title: "Look up the weather", quiet: false }], ["plugin_8", { title: "Count", quiet: true }]]);

    render(
      <MantineProvider env="test">
        <AssistantProvider
          client={host.client}
          defaultTool={{
            label: made => plugins.get(made.name)?.title ?? made.name,
            display: made => plugins.get(made.name)?.quiet ? "hidden" : "grouped"
          }}
        >
          <AssistantPanel />
        </AssistantProvider>
      </MantineProvider>
    );
    await ask(host, "Will it rain?");

    for (const name of plugins.keys()) {
      await host.say(...call(name, name, {}), {
        type: "tool_output_available",
        tool_call_id: name,
        name,
        output: {}
      });
    }

    await host.say(...prose("No."), FINISH);
    expect(screen.getByRole("button", { name: "Look up the weather" })).toBeInTheDocument();
    expect(document.body).not.toHaveTextContent(/Count|plugin_/);
  });
});

function NextQuestions({ message }: { message: UiMessage }) {
  const send = useSend();
  const lines = messageFences(message)
    .filter(({ language, closed }) => closed && language === "next_questions")
    .flatMap(({ code }) => code.split("\n"));

  return [...new Set(lines)]
    .filter(line => line.trim() !== "")
    .map(question => <button key={question} type="button" onClick={() => void send(question)}>{question}</button>);
}

describe("a host whose model says what may be asked next", () => {
  it("draws that under the reply, which holds nothing of it, drawn or copied", async () => {
    const host = server();
    const writeText = vi.fn(() => Promise.resolve());

    vi.stubGlobal("navigator", Object.create(navigator, { clipboard: { value: { writeText } } }));

    render(
      <MantineProvider env="test">
        <AssistantProvider client={host.client} fenceRenderers={{ next_questions: "hidden" }}>
          <AssistantPanel
            messageActions={message => (
              <>
                <Actions message={message} />
                <NextQuestions message={message} />
              </>
            )}
          />
        </AssistantProvider>
      </MantineProvider>
    );
    await ask(host, "What waits for me?");
    await host.say(...prose("Three requests.\n\n```next_questions\nWhich is the oldest?\n\nApprove them all.\nApprove them all.\n```"));

    expect(screen.getByText("Three requests.")).toBeInTheDocument();
    expect(document.body).not.toHaveTextContent(/next_questions|oldest/);

    await host.say(FINISH);
    fireEvent.click(await screen.findByRole("button", { name: "Copy" }));
    expect(writeText).toHaveBeenCalledExactlyOnceWith("Three requests.");

    fireEvent.click(screen.getByRole("button", { name: "Approve them all." }));
    await waitFor(() => expect(host.client.getState().messages.at(-2)).toMatchObject({ role: "user", parts: [{ type: "text", text: "Approve them all." }] }));

    vi.unstubAllGlobals();
  });
});
