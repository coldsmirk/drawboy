// The provider + hooks binding the framework-free client onto React: one context carrying the
// client, the locale, and the host's override points; state consumption through
// useSyncExternalStore (the client's snapshots are immutable per change, so the store contract
// holds by construction).

import type { AssistantClient, AssistantClientState } from "@coldsmirk/drawboy-core";
import type { ReactNode } from "react";

import type { AssistantLocale } from "./locales";

import { createContext, use, useMemo, useSyncExternalStore } from "react";

import { en } from "./locales";

/**
 * A per-tool custom renderer: replaces the default ToolCard for that tool name.
 */
export type ToolRenderer = (part: {
  tool_call_id: string;
  name: string;
  input: unknown;
  state: string;
  summary?: string;
}) => ReactNode;

/**
 * Everything the UI knows about one tool, keyed by its wire name in
 * [`AssistantProviderProps.tools`]. Every field is optional and layered over the kit's
 * defaults: a missing `label` falls back to the locale's built-in tool names, then the wire
 * name; a missing `icon` to the built-in tools' icons, then the generic tool glyph; a missing
 * `render` to the default `ToolCard`.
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
   * Replaces the default ToolCard for this tool wholesale.
   */
  render?: ToolRenderer;
}

/**
 * A per-kind custom interaction card (keyed `question` / `approval`, or a tool name).
 */
export type InteractionRenderer = (card: {
  id: string;
  kind: "question" | "approval";
  name: string;
  payload: unknown;
  answer: (response: Record<string, unknown>) => void;
}) => ReactNode;

/**
 * A per-`data_type` renderer for host extension frames.
 */
export type DataRenderer = (payload: unknown) => ReactNode;

export interface AssistantUiConfig {
  client: AssistantClient;
  locale: AssistantLocale;
  /**
   * The host's tool registry: one [`ToolFace`] per wire name. Unregistered tools fall back to
   * the kit's defaults per field.
   */
  tools: Record<string, ToolFace>;
  interactionRenderers: Record<string, InteractionRenderer>;
  dataRenderers: Record<string, DataRenderer>;
}

const AssistantContext = createContext<AssistantUiConfig | null>(null);
AssistantContext.displayName = "AssistantContext";

export interface AssistantProviderProps {
  client: AssistantClient;
  locale?: AssistantLocale;
  tools?: Record<string, ToolFace>;
  interactionRenderers?: Record<string, InteractionRenderer>;
  dataRenderers?: Record<string, DataRenderer>;
  children: ReactNode;
}

const NO_TOOLS: Record<string, ToolFace> = {};
const NO_INTERACTION_RENDERERS: Record<string, InteractionRenderer> = {};
const NO_DATA_RENDERERS: Record<string, DataRenderer> = {};

export function AssistantProvider({
  client,
  locale = en,
  tools = NO_TOOLS,
  interactionRenderers = NO_INTERACTION_RENDERERS,
  dataRenderers = NO_DATA_RENDERERS,
  children
}: AssistantProviderProps) {
  const value = useMemo(
    () => {
      return {
        client,
        locale,
        tools,
        interactionRenderers,
        dataRenderers
      };
    },
    [client, locale, tools, interactionRenderers, dataRenderers]
  );

  return <AssistantContext value={value}>{children}</AssistantContext>;
}

export function useAssistantUi(): AssistantUiConfig {
  const context = use(AssistantContext);

  if (!context) {
    throw new Error("drawboy components must be rendered inside <AssistantProvider>");
  }

  return context;
}

/**
 * The client behind the current provider.
 */
export function useAssistant(): AssistantClient {
  return useAssistantUi().client;
}

/**
 * The locale behind the current provider.
 */
export function useAssistantLocale(): AssistantLocale {
  return useAssistantUi().locale;
}

/**
 * The client's live state. One immutable snapshot per change — components re-render on any
 * state change, which is the right granularity for a chat panel (the transcript is the bulk of
 * it and settled messages are referentially stable for memoized rows).
 */
export function useAssistantState(): AssistantClientState {
  const client = useAssistant();

  return useSyncExternalStore(client.subscribe, client.getState, client.getState);
}
