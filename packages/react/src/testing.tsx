// Test harness internals: a scriptable in-memory AssistantClient and the provider wrapper the
// component specs render inside. Not exported from the package — specs import it directly.

import type {
  AssistantClient,
  AssistantClientState,
  UiMessage
} from "@coldsmirk/drawboy-core";
import type { ReactElement, ReactNode } from "react";

import type { AssistantProviderProps } from "./context";

import { MantineProvider } from "@mantine/core";
import { render } from "@testing-library/react";

import { AssistantProvider } from "./context";

const IDLE_STATE: AssistantClientState = {
  sessionId: null,
  messages: [],
  status: "idle",
  usage: null,
  compacting: false,
  compactingSession: null,
  loadingSession: false,
  pendingInteraction: null
};

export interface FakeClient extends AssistantClient {
  setState: (patch: Partial<AssistantClientState>) => void;
  answered: Array<Record<string, unknown>>;
}

export function fakeClient(initial: Partial<AssistantClientState> = {}): FakeClient {
  let state: AssistantClientState = { ...IDLE_STATE, ...initial };
  const listeners = new Set<() => void>();
  const answered: Array<Record<string, unknown>> = [];

  return {
    answered,
    getState: () => state,
    subscribe: listener => {
      listeners.add(listener);

      return () => {
        listeners.delete(listener);
      };
    },
    setState: patch => {
      state = { ...state, ...patch };

      for (const listener of listeners) {
        listener();
      }
    },
    send: () => Promise.resolve("completed"),
    cancel: () => undefined,
    newSession: () => undefined,
    openSession: () => Promise.resolve(),
    answerInteraction: response => {
      answered.push(response);
      state = { ...state, pendingInteraction: null };

      for (const listener of listeners) {
        listener();
      }
    },
    compactSession: () => Promise.resolve(),
    fetchStatus: () => Promise.resolve({
      enabled: true,
      provider: "deepseek",
      model: "deepseek-v4-pro",
      vision: false,
      context_window: 131_072
    }),
    fetchSessions: () => Promise.resolve([]),
    deleteSession: () => Promise.resolve(),
    fetchConfig: () => Promise.resolve({
      providers: [],
      source: null,
      enabled: false,
      active: null,
      configs: {}
    }),
    setActiveProvider: () => Promise.reject(new Error("not scripted"))
  };
}

export function renderWithAssistant(
  ui: ReactElement,
  client: FakeClient,
  overrides: Partial<Omit<AssistantProviderProps, "client" | "children">> = {}
) {
  function Wrapper({ children }: { children: ReactNode }) {
    return (
      <MantineProvider>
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
