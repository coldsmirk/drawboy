// The wire contract (docs/PROTOCOL.md), hand-written and fixture-verified: the Rust side pins
// every frame kind and a full-turn transcript into protocol/fixtures/*.json; the fixture tests
// here parse the same files, so the two sides cannot drift silently.

/**
 * One streamed protocol frame (PROTOCOL.md §3).
 */
export type Frame
  = | { type: "turn_start"; session_id: string; message_id: string }
    | { type: "step_start" }
    | { type: "step_end" }
    | { type: "text_start"; id: string }
    | { type: "text_delta"; id: string; delta: string }
    | { type: "text_end"; id: string }
    | { type: "reasoning_start"; id: string }
    | { type: "reasoning_delta"; id: string; delta: string }
    | { type: "reasoning_end"; id: string }
    | { type: "tool_input_available"; id: string; name: string; input: unknown }
    | { type: "tool_output_available"; id: string; name: string; summary: string }
    | { type: "tool_output_error"; id: string; name: string; summary: string }
    | { type: "tool_output_denied"; id: string; name: string; summary: string }
    | {
      type: "interaction_request";
      id: string;
      tool_call_id: string | null;
      kind: InteractionKind;
      name: string;
      payload: unknown;
    }
    | { type: "interaction_resolved"; id: string; tool_call_id: string | null }
    | { type: "usage"; used: number; max: number; source: UsageSource }
    | { type: "compaction_start" }
    | { type: "compaction_end"; mode: CompactionMode; failed: boolean }
    | { type: "data"; data_type: string; payload: unknown }
    | { type: "error"; message: string }
    | { type: "abort"; reason: AbortReason }
    | { type: "finish" };

export type InteractionKind = "question" | "approval";
export type UsageSource = "reported" | "estimated";
export type CompactionMode = "summary" | "truncate";
export type AbortReason = "superseded" | "stalled" | "tool_timeout" | "audit_unavailable";

/**
 * The tool part's state machine (PROTOCOL.md §4).
 */
export type ToolState
  = | "input_available"
    | "approval_requested"
    | "approval_responded"
    | "output_available"
    | "output_error"
    | "output_denied"
    | "interrupted";

export type UserPart
  = | { type: "text"; text: string }
    | { type: "image"; src: string };

/**
 * One part of an assistant message. The first four shapes are the server contract (the session
 * detail derives them); the last three are **client-only** — ephemeral live-view parts the
 * reducer appends for host data frames, turn errors, and aborts. They are never persisted and
 * never appear in a restored session (PROTOCOL.md §6).
 */
export type AssistantPart
  = | { type: "step_start" }
    | { type: "text"; text: string }
    | { type: "reasoning"; text: string }
    | {
      type: "tool";
      tool_call_id: string;
      name: string;
      input: unknown;
      state: ToolState;
      summary?: string;
    }
    | { type: "data"; data_type: string; payload: unknown }
    | { type: "error"; message: string }
    | { type: "notice"; code: NoticeCode };

/**
 * A client-appended connection-outcome note (rendered from the UI's locale, never prose from
 * the core): what the send-outcome reconciliation concluded after a transport failure, or why
 * the runtime ended the turn.
 */
export type NoticeCode
  = | "delivered_interrupted"
    | "turn_still_running"
    | "outcome_unknown"
    | AbortReason;

/**
 * One display message (PROTOCOL.md §6) — the shape both the reducer and the server produce.
 */
export type UiMessage
  = | { role: "user"; parts: UserPart[] }
    | { role: "assistant"; parts: AssistantPart[] }
    | { role: "compaction"; parts: [{ type: "text"; text: string }] };

/**
 * The lean session listing row.
 */
export interface SessionSummary {
  id: string;
  title: string;
  created_at: string;
  updated_at: string;
}

/**
 * `GET /sessions/{id}` (PROTOCOL.md §7.2).
 */
export interface SessionDetail {
  id: string;
  title: string;
  created_at: string;
  updated_at: string;
  turn_active: boolean;
  turn_message_id: string | null;
  last_message_id: string | null;
  messages: UiMessage[];
  context: { tokens: number | null; window: number | null };
}

/**
 * `POST /sessions/{id}/compact`.
 */
export interface CompactResponse {
  compacted: boolean;
  mode?: CompactionMode;
  messages?: UiMessage[];
  context?: { tokens: number; window: number; source: UsageSource };
}

/**
 * One inline image attachment on a chat request (base64, no data-URL prefix).
 */
export interface ChatAttachment {
  media_type: string;
  data: string;
}

/**
 * The context gauge.
 */
export interface ContextUsage {
  used: number;
  max: number;
  source: UsageSource;
}

/**
 * A parked interaction awaiting the user, as the client store exposes it.
 */
export interface PendingInteraction {
  id: string;
  toolCallId: string | null;
  kind: InteractionKind;
  name: string;
  payload: unknown;
}

/**
 * `GET /status`.
 */
export interface AssistantStatus {
  enabled: boolean;
  provider: string | null;
  model: string | null;
  vision: boolean;
  context_window: number | null;
}

/**
 * One provider this build speaks (the server catalog — PROTOCOL.md §7.4).
 */
export interface ProviderDescriptor {
  id: string;
  label: string;
  default_model: string;
  requires_api_key: boolean;
  default_context_window: number;
  probes_local_instance: boolean;
}

/**
 * One stored provider's redacted view (the key never leaves the server).
 */
export interface ProviderConfigView {
  provider: string;
  model: string;
  base_url: string;
  context_window: number | null;
  vision: boolean;
  has_api_key: boolean;
}

/**
 * `GET /config` — the whole provider-configuration read.
 */
export interface ConfigResponse {
  providers: ProviderDescriptor[];
  source: "database" | "environment" | null;
  enabled: boolean;
  active: string | null;
  configs: Record<string, ProviderConfigView>;
}

/**
 * Parse one SSE data payload into a {@link Frame}, or null for unparseable/foreign payloads
 * (skipped — forward compatibility; unknown frame TYPES are kept and ignored downstream,
 * unknown SHAPES are dropped here).
 */
export function parseFrame(data: string): Frame | null {
  try {
    const frame = JSON.parse(data) as Frame;

    return typeof frame === "object" && frame !== null && "type" in frame ? frame : null;
  } catch {
    return null;
  }
}
