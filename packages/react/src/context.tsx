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
  ToolState
} from "@coldsmirk/drawboy-core";
import type { ComponentType, ReactNode, RefObject } from "react";
import type { Components, Options } from "react-markdown";

import type { AssistantLocale } from "./locales";

import { createContext, use, useEffect, useMemo, useRef, useSyncExternalStore } from "react";

import { en } from "./locales";

/**
 * A tool part as the renderers see it.
 */
export interface ToolPartView {
  tool_call_id: string;
  name: string;
  input: unknown;
  state: ToolState;
  summary?: string;
}

/**
 * A per-tool custom renderer: replaces the default ToolCard for that tool name.
 */
export type ToolRenderer = (part: ToolPartView) => ReactNode;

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
 * {@link AssistantProviderProps.tools}. Every field is optional and layered over the kit's
 * defaults: a missing `label` falls back to the locale's built-in tool names, then the wire
 * name; a missing `icon` to the built-in tools' icons, then the generic tool glyph; a missing
 * `subject` to the call's most id-ish argument; a missing `render` to the default `ToolCard`; a
 * missing `interaction` to the kind's card.
 */
export interface ToolFace {
  /**
   * The display name shown on the tool card header and the approval card.
   */
  label?: string;
  /**
   * The identity icon leading the tool card header. Any icon set works — the card normalizes
   * the rendered SVG's size and color.
   */
  icon?: ReactNode;
  /**
   * What a call is about, in the host's own terms — the record it reads or changes, named as the
   * host's UI names it, where the arguments carry only an id. Shown beside the label on the tool
   * card's header and on the approval card, so a transcript scans and an approval names what it
   * changes. A component, so it may look the record up; it renders nothing to show nothing.
   */
  subject?: ComponentType<{ input: unknown }>;
  /**
   * Replaces the default ToolCard for this tool wholesale.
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
 * Where focus returns when a card it sat in goes away: the composer registers itself here.
 */
const ComposerFocusContext = createContext<RefObject<(() => void) | null> | null>(null);
ComposerFocusContext.displayName = "AssistantComposerFocusContext";

export interface AssistantProviderProps {
  client: AssistantClient;
  locale?: AssistantLocale;
  tools?: Record<string, ToolFace>;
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
  interactionRenderers = NO_INTERACTION_RENDERERS,
  dataRenderers = NO_DATA_RENDERERS,
  fenceRenderers = NO_FENCE_RENDERERS,
  markdown = NO_MARKDOWN_OPTIONS,
  children
}: AssistantProviderProps) {
  const composerFocus = useRef<(() => void) | null>(null);

  // The server's status (the model, vision, the limits) — read once per client.
  useEffect(() => {
    void client.refreshStatus();
  }, [client]);

  const ui = useMemo(
    () => {
      return {
        locale,
        tools,
        interactionRenderers,
        dataRenderers,
        fenceRenderers,
        markdown
      };
    },
    [locale, tools, interactionRenderers, dataRenderers, fenceRenderers, markdown]
  );

  return (
    <ClientContext value={client}>
      <UiContext value={ui}>
        <ComposerFocusContext value={composerFocus}>
          {children}
        </ComposerFocusContext>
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
