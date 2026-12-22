// The provider + hooks binding the framework-free client onto React. Two contexts: the client
// (stable for the provider's life) and the UI configuration (locale, registries, markdown
// options), so a component that needs only the client never re-renders for a configuration
// change. State flows through useSyncExternalStore; `useAssistantSelector` subscribes to one
// slice, so a component re-renders only when its slice changes — the client's snapshots are
// immutable per change and keep untouched fields referentially stable.

import type {
  AssistantClient,
  AssistantClientState,
  InteractionAnswer,
  InteractionKind,
  SendOptions,
  SendResolution,
  ToolState
} from "@coldsmirk/drawboy-core";
import type { ComponentType, ReactNode, RefObject } from "react";
import type { Components, Options } from "react-markdown";

import type { AssistantLocale } from "./locales";

import { createContext, use, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from "react";

import { en } from "./locales";

/**
 * A tool part as the renderers see it.
 */
export interface ToolPartView {
  tool_call_id: string;
  name: string;
  /**
   * The call's arguments; `null` while the model is still writing them.
   */
  input: unknown;
  state: ToolState;
  /**
   * The kind of the first card the call showed the user; absent for a call that asked nothing.
   */
  asked?: InteractionKind;
  summary?: string;
  /**
   * What the user said instead of approving.
   */
  words?: string;
}

/**
 * What a host draws of a call. Called as a component, so it may use hooks.
 */
export type ToolRenderer = (part: ToolPartView) => ReactNode;

/**
 * A few words about a call, in the host's voice: fixed ones, or drawn from the call — called as a
 * component, so they may look a record up — where `null` says nothing.
 */
export type ToolPhrase = string | ((part: ToolPartView) => ReactNode);

/**
 * A waiting card as a custom renderer sees it.
 */
export interface InteractionCardProps {
  id: string;
  toolCallId: string;
  kind: InteractionKind;
  name: string;
  payload: unknown;
  /**
   * An answer is on its way: render the card inert.
   */
  answering: boolean;
  answer: (answer: InteractionAnswer) => void;
}

/**
 * A custom interaction card.
 */
export type InteractionRenderer = (card: InteractionCardProps) => ReactNode;

/**
 * Everything the UI knows about one tool, keyed by its wire name in
 * {@link AssistantProviderProps.tools}. Every field is optional.
 *
 * A call that asks nothing of the user is told in the transcript's activity line, where a run of
 * them is one: `doing` while it runs, `done` once it has, `found` beside it, `by` beneath it once
 * the line is opened. A call that asked — an approval, a question — stands in a line of its own:
 * its `label`, its `subject`, how it came out, and `why` where it failed.
 */
export interface ToolFace {
  /**
   * The act, as the host's own buttons name it: on the approval card, on its button, and on the
   * call's line. Read from the arguments where one tool stands for several acts (`null` while the
   * model is still writing them). Left out: the locale's name for a built-in tool, then the wire
   * name.
   */
  label?: string | ((input: unknown) => string);
  /**
   * The act's icon. Any icon set works: its size and color are normalized. Left out: a built-in
   * tool's own, then the generic tool glyph.
   */
  icon?: ReactNode;
  /**
   * What a call is about, in the host's own terms — the record it reads or changes, named as the
   * host's UI names it, where the arguments carry only an id. Shown beside the label. A component,
   * so it may look the record up; it renders nothing to show nothing. Left out: the call's most
   * id-ish argument.
   */
  subject?: ComponentType<{ input: unknown }>;
  /**
   * What the call is doing: "Searching leave requests". Left out: the label, under way.
   */
  doing?: ToolPhrase;
  /**
   * What the call did: "Searched leave requests". Left out: the label and the subject.
   */
  done?: ToolPhrase;
  /**
   * What came of a call that succeeded, in a word or two: "3 found". Left out: nothing.
   */
  found?: ToolPhrase;
  /**
   * What the call went by, where that narrows it: "Status is Pending". Left out: nothing.
   */
  by?: ToolPhrase;
  /**
   * Why a call that asked the user did not succeed. Left out: nothing — a tool's error is written
   * for the model.
   */
  why?: ToolPhrase;
  /**
   * What the call asks and what it left, in full: the body of its approval card, and what its line
   * opens onto once it is answered. Left out: {@link AssistantProviderProps.toolDetail}, then the
   * arguments of an approval by name and the answers to a question; any other call's line opens
   * onto nothing.
   */
  detail?: ToolRenderer;
  /**
   * Draws the call whole, in a place of its own in the transcript. While the call waits on the
   * user, its card stands there instead.
   */
  render?: ToolRenderer;
  /**
   * Replaces the default interaction card for this tool's approvals and questions.
   */
  interaction?: InteractionRenderer;
}

/**
 * A `data` part as a renderer sees it.
 */
export interface DataPartView {
  tool_call_id: string;
  data_type: string;
  payload: unknown;
}

/**
 * A per-`data_type` renderer for the data parts tools emit.
 */
export type DataRenderer = (part: DataPartView) => ReactNode;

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
 * block; `@coldsmirk/drawboy-react/mermaid` and `@coldsmirk/drawboy-react/html` give the renderers
 * a host opts into for diagrams and sandboxed previews.
 */
export type FenceRenderer = (fence: FenceProps) => ReactNode;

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

export interface AssistantUiConfig {
  locale: AssistantLocale;
  /**
   * The host's tool registry: one {@link ToolFace} per wire name.
   */
  tools: Record<string, ToolFace>;
  /**
   * What a call's line opens onto where its face gives no `detail`.
   */
  toolDetail: ToolRenderer | null;
  /**
   * Custom interaction cards by kind (a tool's own `interaction` wins).
   */
  interactionRenderers: Partial<Record<InteractionKind, InteractionRenderer>>;
  dataRenderers: Record<string, DataRenderer>;
  /**
   * Fence renderers by language, over the default (a formula's source, with math on); `null`
   * turns a default off.
   */
  fenceRenderers: Record<string, FenceRenderer | null>;
  markdown: MarkdownOptions;
}

const ClientContext = createContext<AssistantClient | null>(null);
ClientContext.displayName = "AssistantClientContext";

const UiContext = createContext<AssistantUiConfig | null>(null);
UiContext.displayName = "AssistantUiContext";

/**
 * The host's context for the turn about to start, read as it is sent.
 */
const SendContext = createContext<(() => unknown) | null>(null);
SendContext.displayName = "AssistantSendContext";

/**
 * Where focus returns when a card it sat in goes away: the composer registers itself here.
 */
const ComposerFocusContext = createContext<RefObject<(() => void) | null> | null>(null);
ComposerFocusContext.displayName = "AssistantComposerFocusContext";

export interface AssistantProviderProps {
  client: AssistantClient;
  locale?: AssistantLocale;
  tools?: Record<string, ToolFace>;
  /**
   * What a call's line opens onto where its face gives no `detail` of its own. Give
   * `part => <ToolJson part={part} />` to see every call's arguments and answer as they went over
   * the wire.
   */
  toolDetail?: ToolRenderer;
  /**
   * The host's context for each turn (`context` of the chat request), read as the turn is sent —
   * from the composer, a suggestion, or a question asked again.
   */
  getContext?: () => unknown;
  interactionRenderers?: Partial<Record<InteractionKind, InteractionRenderer>>;
  dataRenderers?: Record<string, DataRenderer>;
  fenceRenderers?: Record<string, FenceRenderer | null>;
  markdown?: MarkdownOptions;
  children: ReactNode;
}

const NO_TOOLS: Record<string, ToolFace> = {};
const NO_INTERACTION_RENDERERS: Partial<Record<InteractionKind, InteractionRenderer>> = {};
const NO_DATA_RENDERERS: Record<string, DataRenderer> = {};
const NO_FENCE_RENDERERS: Record<string, FenceRenderer | null> = {};
const NO_MARKDOWN_OPTIONS: MarkdownOptions = {};

export function AssistantProvider({
  client,
  locale = en,
  tools = NO_TOOLS,
  toolDetail,
  getContext,
  interactionRenderers = NO_INTERACTION_RENDERERS,
  dataRenderers = NO_DATA_RENDERERS,
  fenceRenderers = NO_FENCE_RENDERERS,
  markdown = NO_MARKDOWN_OPTIONS,
  children
}: AssistantProviderProps) {
  const composerFocus = useRef<(() => void) | null>(null);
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
        toolDetail: toolDetail ?? null,
        interactionRenderers,
        dataRenderers,
        fenceRenderers,
        markdown
      };
    },
    [locale, tools, toolDetail, interactionRenderers, dataRenderers, fenceRenderers, markdown]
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
 * Reads the host's context for the turn about to start.
 */
export function useTurnContext(): () => unknown {
  const read = use(SendContext);

  if (!read) {
    throw new Error(OUTSIDE_PROVIDER);
  }

  return read;
}

/**
 * Sends a message with the host's context for its turn: what a host's own start page or prompts
 * call.
 */
export function useSend(): (text: string, options?: Omit<SendOptions, "context">) => Promise<SendResolution> {
  const client = useAssistant();
  const readContext = useTurnContext();

  return useCallback((text, options) => client.send(text, { ...options, context: readContext() }), [client, readContext]);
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

/**
 * The composer's focus seam (internal).
 */
export function useComposerFocus(): RefObject<(() => void) | null> {
  const holder = use(ComposerFocusContext);

  if (!holder) {
    throw new Error(OUTSIDE_PROVIDER);
  }

  return holder;
}
