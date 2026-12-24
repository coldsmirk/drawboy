// The provider + hooks binding the framework-free client onto React. Two contexts: the client
// (stable for the provider's life) and the UI configuration (locale, registries, markdown
// options), so a component that needs only the client never re-renders for a configuration
// change. State flows through useSyncExternalStore; `useAssistantSelector` subscribes to one
// slice, so a component re-renders only when its slice changes — the client's snapshots are
// immutable per change and keep untouched fields referentially stable.

import type {
  AssistantClient,
  AssistantClientState,
  DataPart,
  SendOptions,
  SendOutcome,
  TurnOptions
} from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";
import type { Components, Options } from "react-markdown";

import type { ToolFace, ToolFaces } from "./faces";
import type { AssistantLocale } from "./locales";

import { createContext, use, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";

import { ComposerFocusContext, createComposerFocus } from "./composer-focus";
import { en } from "./locales";

/**
 * A per-`data_type` renderer for the data parts tools emit, rendered as a component.
 */
export type DataRenderer = (part: DataPart) => ReactNode;

/**
 * A fenced code block as a fence renderer sees it.
 */
export interface FenceProps {
  code: string;
  /**
   * The fence's language, lowercased.
   */
  language: string;
  /**
   * The fence sits in a still-streaming message (its code is incomplete).
   */
  live: boolean;
}

/**
 * A per-language renderer for fenced code in assistant prose. A fence no renderer takes is a code
 * block; `@coldsmirk/drawboy-react/mantine/mermaid` and `@coldsmirk/drawboy-react/mantine/html` give
 * the renderers a host opts into for diagrams and sandboxed previews.
 */
export type FenceRenderer = (fence: FenceProps) => ReactNode;

/**
 * What a host makes of fenced code, by language: a renderer, over the default (a formula's source,
 * with math on), which `null` turns off; or `"hidden"`, for a fence the model writes for the host
 * and not for the reader. The kit neither draws that one nor copies it, at no moment of a reply being
 * written; `@coldsmirk/drawboy-react/fences` has what reads it (`messageFences`), and what leaves it
 * out of a message for a host that draws its own (`shownMessage`).
 */
export type FenceRenderers = Record<string, FenceRenderer | "hidden" | null>;

/**
 * react-markdown's own plugin-list type, re-derived so this package adds no unified dep.
 */
export type PluggableList = NonNullable<Options["remarkPlugins"]>;

/**
 * Math in assistant prose, as `@coldsmirk/drawboy-react/math` gives it: the plugins that read a
 * formula out of the prose, and those that render it, loaded on the first formula — prose
 * without math never pays for them.
 */
export interface MarkdownMath {
  /**
   * The remark plugins that read formulas out of the prose.
   */
  remarkPlugins: PluggableList;
  /**
   * The rehype plugins that render formulas, once loaded; `null` before.
   */
  loaded: () => PluggableList | null;
  /**
   * Loads the rehype plugins that render formulas; a failed load may be asked again.
   */
  load: () => Promise<PluggableList>;
}

/**
 * How assistant prose renders.
 */
export interface MarkdownOptions {
  /**
   * Whether an image in the prose may load. By default none does: a remote image in model
   * output is a zero-click exfiltration channel (a prompt-injected URL carrying conversation
   * data), so each renders as a link the user may choose to open.
   */
  allowImage?: (url: string) => boolean;
  /**
   * Math between `$$` delimiters (`@coldsmirk/drawboy-react/math`, with its stylesheet
   * `@coldsmirk/drawboy-react/math.css`). Left out, a formula stays its source: nothing renders
   * it, and nothing of a renderer or its fonts is loaded.
   */
  math?: MarkdownMath;
  remarkPlugins?: PluggableList;
  rehypePlugins?: PluggableList;
  /**
   * Component overrides merged over the defaults.
   */
  components?: Components;
}

export interface AssistantUiConfig extends ToolFaces {
  locale: AssistantLocale;
  showReasoning: boolean;
  dataRenderers: Record<string, DataRenderer>;
  fenceRenderers: FenceRenderers;
  markdown: MarkdownOptions;
}

const ClientContext = createContext<AssistantClient | null>(null);
ClientContext.displayName = "AssistantClientContext";

const UiContext = createContext<AssistantUiConfig | null>(null);
UiContext.displayName = "AssistantUiContext";

/**
 * The host's context for a turn, read as it begins.
 */
const SendContext = createContext<(() => unknown) | null>(null);
SendContext.displayName = "AssistantSendContext";

export interface AssistantProviderProps {
  client: AssistantClient;
  locale?: AssistantLocale;
  /**
   * How each tool's calls are drawn and spoken of, by its wire name.
   */
  tools?: Record<string, ToolFace>;
  /**
   * The same for every tool, member by member, where its own face says nothing: `{ display:
   * "standalone", detail: ToolJson }` for a developer's tool, `{ display: "hidden" }` for readers
   * who care for the answer alone.
   */
  defaultTool?: ToolFace;
  /**
   * Whether the model's reasoning is drawn (it is, unless this says not). Either way the reply says
   * that it works while the model reasons.
   */
  showReasoning?: boolean;
  /**
   * The host's context for each turn (`context` of the request), read as the turn is sent — from the
   * composer, a suggestion, a question asked again — or the context is folded.
   */
  getContext?: () => unknown;
  dataRenderers?: Record<string, DataRenderer>;
  fenceRenderers?: FenceRenderers;
  markdown?: MarkdownOptions;
  children: ReactNode;
}

const NO_TOOLS: Record<string, ToolFace> = {};
const NO_FACE: ToolFace = {};
const NO_DATA_RENDERERS: Record<string, DataRenderer> = {};
const NO_FENCE_RENDERERS: FenceRenderers = {};
const NO_MARKDOWN_OPTIONS: MarkdownOptions = {};

export function AssistantProvider({
  client,
  locale = en,
  tools = NO_TOOLS,
  defaultTool = NO_FACE,
  showReasoning = true,
  getContext,
  dataRenderers = NO_DATA_RENDERERS,
  fenceRenderers = NO_FENCE_RENDERERS,
  markdown = NO_MARKDOWN_OPTIONS,
  children
}: AssistantProviderProps) {
  const [composerFocus] = useState(createComposerFocus);
  // Hosts write this inline: its identity changes with every render, and nothing re-renders for it.
  const latestContext = useRef(getContext);
  const readContext = useCallback(() => latestContext.current?.(), []);

  useLayoutEffect(() => {
    latestContext.current = getContext;
  });

  // The server's status (the model, vision, the limits) — read once per client.
  useEffect(() => {
    void client.refreshStatus();
  }, [client]);

  const ui = useMemo(
    () => {
      return {
        locale,
        tools,
        defaultTool,
        showReasoning,
        dataRenderers,
        fenceRenderers,
        markdown
      };
    },
    [locale, tools, defaultTool, showReasoning, dataRenderers, fenceRenderers, markdown]
  );

  return (
    <ClientContext value={client}>
      <UiContext value={ui}>
        <SendContext value={readContext}>
          <ComposerFocusContext value={composerFocus}>
            {children}
          </ComposerFocusContext>
        </SendContext>
      </UiContext>
    </ClientContext>
  );
}

const OUTSIDE_PROVIDER = "drawboy components must be rendered inside <AssistantProvider>";

/**
 * The client behind the current provider.
 */
export function useAssistant(): AssistantClient {
  const client = use(ClientContext);

  if (!client) {
    throw new Error(OUTSIDE_PROVIDER);
  }

  return client;
}

/**
 * The UI configuration behind the current provider.
 */
export function useAssistantUi(): AssistantUiConfig {
  const ui = use(UiContext);

  if (!ui) {
    throw new Error(OUTSIDE_PROVIDER);
  }

  return ui;
}

/**
 * The locale behind the current provider.
 */
export function useAssistantLocale(): AssistantLocale {
  return useAssistantUi().locale;
}

/**
 * What a turn of this view runs with, read as it begins: the host's context.
 */
export function useTurnOptions(): () => TurnOptions {
  const read = use(SendContext);

  if (!read) {
    throw new Error(OUTSIDE_PROVIDER);
  }

  return useCallback(() => {
    return { context: read() };
  }, [read]);
}

/**
 * Sends a message with the host's context for its turn: what a host's own start page or prompts
 * call.
 */
export function useSend(): (text: string, options?: Omit<SendOptions, "context">) => Promise<SendOutcome> {
  const client = useAssistant();
  const turnOptions = useTurnOptions();

  return useCallback((text, options) => client.send(text, { ...options, ...turnOptions() }), [client, turnOptions]);
}

/**
 * What a composer's Enter does, with the host's context for the turn: sends the client's draft or,
 * where it is words alone and an approval waits, declines that with them.
 */
export function useSubmitDraft(): () => Promise<SendOutcome | "answered"> {
  const client = useAssistant();
  const turnOptions = useTurnOptions();

  return useCallback(() => client.submitDraft(turnOptions()), [client, turnOptions]);
}

/**
 * One slice of the client's live state; the component re-renders only when the slice changes.
 * The selector must return a state field or a value derived to a primitive — a fresh object per
 * call would never compare equal.
 */
export function useAssistantSelector<T>(selector: (state: AssistantClientState) => T): T {
  const client = useAssistant();
  const read = (): T => selector(client.getState());

  return useSyncExternalStore(client.subscribe, read, read);
}

/**
 * The client's whole live state — the component re-renders on every change (streaming
 * included); prefer {@link useAssistantSelector} for anything but a whole-state view.
 */
export function useAssistantState(): AssistantClientState {
  const client = useAssistant();

  return useSyncExternalStore(client.subscribe, client.getState, client.getState);
}
