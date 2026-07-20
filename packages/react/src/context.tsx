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

/**
 * The pluggable code highlighter: return highlighted markup for a fence, or null to fall back
 * to the plain default. Hosts inject shiki/prism/whatever here — the package hard-depends on
 * none of them.
 */
export type CodeHighlighter = (code: string, language: string | undefined) => ReactNode;

export interface AssistantUiConfig {
  client: AssistantClient;
  locale: AssistantLocale;
  /**
   * zh-CN style display names for tool wire names; unknown names render verbatim.
   */
  toolLabels: Record<string, string>;
  toolRenderers: Record<string, ToolRenderer>;
  interactionRenderers: Record<string, InteractionRenderer>;
  dataRenderers: Record<string, DataRenderer>;
  highlightCode?: CodeHighlighter;
}

const AssistantContext = createContext<AssistantUiConfig | null>(null);
AssistantContext.displayName = "AssistantContext";

export interface AssistantProviderProps {
  client: AssistantClient;
  locale?: AssistantLocale;
  toolLabels?: Record<string, string>;
  toolRenderers?: Record<string, ToolRenderer>;
  interactionRenderers?: Record<string, InteractionRenderer>;
  dataRenderers?: Record<string, DataRenderer>;
  highlightCode?: CodeHighlighter;
  children: ReactNode;
}

const NO_LABELS: Record<string, string> = {};
const NO_TOOL_RENDERERS: Record<string, ToolRenderer> = {};
const NO_INTERACTION_RENDERERS: Record<string, InteractionRenderer> = {};
const NO_DATA_RENDERERS: Record<string, DataRenderer> = {};

export function AssistantProvider({
  client,
  locale = en,
  toolLabels = NO_LABELS,
  toolRenderers = NO_TOOL_RENDERERS,
  interactionRenderers = NO_INTERACTION_RENDERERS,
  dataRenderers = NO_DATA_RENDERERS,
  highlightCode,
  children
}: AssistantProviderProps) {
  const value = useMemo(
    () => {
      return {
        client,
        locale,
        toolLabels,
        toolRenderers,
        interactionRenderers,
        dataRenderers,
        highlightCode
      };
    },
    [client, locale, toolLabels, toolRenderers, interactionRenderers, dataRenderers, highlightCode]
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
