// Test harness internals: a scriptable in-memory AssistantClient and the provider wrapper the
// component specs render inside. Not exported from the package — specs import it directly.

import type {
  AssistantClient,
  AssistantClientState,
  AssistantStatus,
  FrameLogEntry,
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

import { AssistantProvider } from "../context";

/**
 * The deployment's default model: no images.
 */
export const PRO: ModelChoice = {
  id: "deepseek/deepseek-v4-pro",
  label: "deepseek-v4-pro",
  provider: "deepseek",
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
  handedBack: [],
  notice: null,
  assistant: null,
  model: null
};

export interface FakeClient extends AssistantClient {
  setState: (patch: Partial<AssistantClientState>) => void;
  answered: InteractionAnswer[];
  sent: string[];
  /**
   * The context each send, and each question asked again, went out with.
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

      return Promise.resolve("completed");
    },
    askAgain: context => {
      client.askedAgain += 1;
      client.contexts.push(context);

      return Promise.resolve("completed");
    },
    fillDraft: text => {
      setState({
        handedBack: [
          ...state.handedBack,
          {
            id: text,
            text,
            options: {}
          }
        ]
      });
    },
    dequeue: id => {
      setState({ queue: state.queue.filter(message => message.id !== id) });
    },
    cancel: () => {
      setState({
        handedBack: [...state.handedBack, ...state.queue],
        queue: [],
        cancelling: true
      });

      return Promise.resolve();
    },
    takeHandedBack: () => {
      const { handedBack } = state;

      setState({ handedBack: [] });

      return handedBack;
    },
    selectModel: id => {
      setState({ model: id });
    },
    newSession: () => {
      setState({ sessionId: null, messages: [] });
    },
    openSession: id => {
      client.opened.push(id);

      return Promise.resolve();
    },
    answerInteraction: answer => {
      client.answered.push(answer);
      setState({ pendingInteraction: null });

      return Promise.resolve();
    },
    compactSession: () => Promise.resolve(),
    deleteSession: id => {
      client.deleted.push(id);

      return Promise.resolve(true);
    },
    refreshStatus: () => {
      setState({ assistant: status });

      return Promise.resolve(status);
    },
    fetchSessions: () => {
      const page = client.sessionPages.shift() ?? { sessions: [], next_cursor: null };

      return page instanceof Error ? Promise.reject(page) : Promise.resolve(page);
    },
    dismissNotice: () => {
      setState({ notice: null });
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
 * An approval that waits, at its call: the client's state while it does.
 */
export function waitingApproval(input: unknown, name = "save_note"): Partial<AssistantClientState> {
  return {
    sessionId: "s1",
    status: "streaming",
    messages: [
      { role: "user", parts: [{ type: "text", text: "save it" }] },
      assistantMessage([
        { type: "step_start" },
        {
          type: "tool",
          tool_call_id: "c1",
          name,
          input,
          state: "approval_requested",
          asked: "approval"
        }
      ])
    ],
    pendingInteraction: {
      id: "i1",
      toolCallId: "c1",
      kind: "approval",
      name,
      payload: input
    }
  };
}
