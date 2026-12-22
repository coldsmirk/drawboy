// Test harness internals: a scriptable in-memory AssistantClient and the provider wrapper the
// component specs render inside. Not exported from the package — specs import it directly.

import type {
  AnswerOutcome,
  AssistantClient,
  AssistantClientState,
  AssistantStatus,
  Draft,
  FrameLogEntry,
  Interaction,
  InteractionAnswer,
  ModelChoice,
  SessionDetail,
  SessionList,
  UiMessage
} from "@coldsmirk/drawboy-core";
import type { ReactElement, ReactNode } from "react";

import type { AssistantProviderProps } from "../context";

import { MantineProvider } from "@mantine/core";
import { render } from "@testing-library/react";

import { approvalOf, toolCall } from "../calls.testing";
import { AssistantProvider } from "../context";

/**
 * The deployment's default model: no images.
 */
export const PRO: ModelChoice = {
  id: "deepseek/deepseek-v4-pro",
  label: "deepseek-v4-pro",
  provider: "deepseek",
  provider_label: "DeepSeek",
  model: "deepseek-v4-pro",
  vision: false,
  context_window: 131_072
};

/**
 * A model an operator may offer beside it: it reads images, in half the window.
 */
export const FLASH: ModelChoice = {
  id: "deepseek/deepseek-v4-flash",
  label: "V4 Flash",
  provider: "deepseek",
  provider_label: "DeepSeek",
  model: "deepseek-v4-flash",
  vision: true,
  context_window: 65_536
};

export const STATUS: AssistantStatus = {
  enabled: true,
  models: [PRO],
  default_model: PRO.id,
  limits: {
    max_message_chars: 32_000,
    max_attachments: 8,
    max_attachment_bytes: 4 * 1024 * 1024,
    max_answer_bytes: 6000
  }
};

const NO_DRAFT: Draft = { text: "", attachments: [] };

const IDLE_STATE: AssistantClientState = {
  sessionId: null,
  messages: [],
  status: "idle",
  usage: null,
  compacting: false,
  compactingSession: null,
  loadingSession: false,
  pendingInteraction: null,
  answering: false,
  retry: null,
  cancelling: false,
  queue: [],
  draft: NO_DRAFT,
  error: null,
  assistant: null,
  model: null
};

export interface FakeClient extends AssistantClient {
  setState: (patch: Partial<AssistantClientState>) => void;
  /**
   * Every answer given, with the card it named.
   */
  answered: Array<{ id: string; answer: InteractionAnswer }>;
  /**
   * What `answerInteraction` comes to; the card goes where it landed.
   */
  answerOutcome: AnswerOutcome;
  sent: string[];
  /**
   * The context each send, question asked again and fold went out with.
   */
  contexts: unknown[];
  /**
   * How many times the latest question was asked again.
   */
  askedAgain: number;
  opened: string[];
  deleted: string[];
  /**
   * What `fetchSessions` answers (a rejection when an Error).
   */
  sessionPages: Array<SessionList | Error>;
  /**
   * What `readSession` answers, by session (a rejection when missing or an Error).
   */
  sessionDetails: Map<string, SessionDetail | Error>;
  /**
   * Hand an entry to the frame log's subscribers.
   */
  logFrame: (entry: FrameLogEntry) => void;
}

export function fakeClient(initial: Partial<AssistantClientState> = {}, status: AssistantStatus = STATUS): FakeClient {
  let state: AssistantClientState = { ...IDLE_STATE, ...initial };
  const listeners = new Set<() => void>();
  const frameListeners = new Set<(entry: FrameLogEntry) => void>();

  function setState(patch: Partial<AssistantClientState>): void {
    state = { ...state, ...patch };

    for (const listener of listeners) {
      listener();
    }
  }

  const client: FakeClient = {
    answered: [],
    answerOutcome: "landed",
    sent: [],
    contexts: [],
    askedAgain: 0,
    opened: [],
    deleted: [],
    sessionPages: [],
    sessionDetails: new Map(),
    getState: () => state,
    subscribe: listener => {
      listeners.add(listener);

      return () => {
        listeners.delete(listener);
      };
    },
    setState,
    send: (text, options) => {
      client.sent.push(text);
      client.contexts.push(options?.context);

      return Promise.resolve("sent");
    },
    submitDraft: options => {
      client.sent.push(state.draft.text);
      client.contexts.push(options?.context);
      setState({ draft: NO_DRAFT });

      return Promise.resolve("sent");
    },
    askAgain: options => {
      client.askedAgain += 1;
      client.contexts.push(options?.context);

      return Promise.resolve("sent");
    },
    setDraft: change => {
      setState({ draft: typeof change === "function" ? change(state.draft) : change });
    },
    dequeue: id => {
      setState({ queue: state.queue.filter(message => message.id !== id) });
    },
    cancel: () => {
      setState({
        draft: { ...state.draft, text: [...state.queue.map(message => message.text), state.draft.text].filter(text => text !== "").join("\n") },
        queue: [],
        cancelling: true
      });

      return Promise.resolve();
    },
    selectModel: id => {
      setState({ model: id });
    },
    newSession: () => {
      setState({ sessionId: null, messages: [] });
    },
    openSession: id => {
      client.opened.push(id);

      return Promise.resolve("opened");
    },
    answerInteraction: (id, answer) => {
      client.answered.push({ id, answer });

      if (client.answerOutcome === "landed") {
        setState({ pendingInteraction: null });
      }

      return Promise.resolve(client.answerOutcome);
    },
    compactSession: options => {
      client.contexts.push(options?.context);

      return Promise.resolve("unchanged");
    },
    deleteSession: id => {
      client.deleted.push(id);

      return Promise.resolve("deleted");
    },
    refreshStatus: () => {
      setState({ assistant: status });

      return Promise.resolve(status);
    },
    fetchSessions: () => {
      const page = client.sessionPages.shift() ?? { sessions: [], next_cursor: null };

      return page instanceof Error ? Promise.reject(page) : Promise.resolve(page);
    },
    clearError: () => {
      setState({ error: null });
    },
    subscribeFrames: listener => {
      frameListeners.add(listener);

      return () => {
        frameListeners.delete(listener);
      };
    },
    logFrame: entry => {
      for (const listener of frameListeners) {
        listener(entry);
      }
    },
    readSession: id => {
      const detail = client.sessionDetails.get(id) ?? new Error(`no session ${id}`);

      return detail instanceof Error ? Promise.reject(detail) : Promise.resolve(detail);
    }
  };

  return client;
}

export function renderWithAssistant(
  ui: ReactElement,
  client: FakeClient,
  overrides: Partial<Omit<AssistantProviderProps, "client" | "children">> = {}
) {
  function Wrapper({ children }: { children: ReactNode }) {
    // Mantine's test environment: no transitions, no portals.
    return (
      <MantineProvider env="test">
        <AssistantProvider client={client} {...overrides}>
          {children}
        </AssistantProvider>
      </MantineProvider>
    );
  }

  return render(ui, { wrapper: Wrapper });
}

export function assistantMessage(parts: Extract<UiMessage, { role: "assistant" }>["parts"]): UiMessage {
  return { role: "assistant", parts };
}

/**
 * A card that waits, at its call: the client's state while it does.
 */
export function waitingOn(interaction: Interaction, name = "save_note"): Partial<AssistantClientState> {
  const input = interaction.kind === "approval" ? interaction.input : {};

  return {
    sessionId: "s1",
    status: "streaming",
    messages: [
      { role: "user", parts: [{ type: "text", text: "save it" }] },
      assistantMessage([{ type: "step_start" }, toolCall("c1", name, { state: "approval_requested" }, { input, interactions: [interaction] })])
    ],
    pendingInteraction: {
      tool_call_id: "c1",
      name,
      interaction
    }
  };
}

/**
 * The approval of a call with `input`, waiting.
 */
export function waitingApproval(input: unknown, name?: string): Partial<AssistantClientState> {
  return waitingOn(approvalOf(input), name);
}
