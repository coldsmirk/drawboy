// The wire contract (docs/PROTOCOL.md, version 4), hand-written and fixture-verified: the Rust
// side records real turns (protocol/fixtures/turns/*.json), every frame kind
// (protocol/fixtures/frames.json), and every REST response (protocol/fixtures/rest/*.json); the
// tests here replay the same files, so the two sides cannot drift silently.

/**
 * The protocol version this client speaks.
 */
export const PROTOCOL_VERSION = 4;

/**
 * The response header carrying the server's protocol version — on every response, errors
 * included, so a refusal from drawboy itself is told apart from a gateway's.
 */
export const PROTOCOL_HEADER = "x-drawboy-protocol";

/**
 * One streamed protocol frame (PROTOCOL.md §3).
 */
export type Frame
  = | { type: "turn_start"; session_id: string; message_id: string; position: number }
    | { type: "step_start" }
    | { type: "step_end" }
    | { type: "text_start"; id: string }
    | { type: "text_delta"; id: string; delta: string }
    | { type: "text_end"; id: string }
    | { type: "reasoning_start"; id: string }
    | { type: "reasoning_delta"; id: string; delta: string }
    | { type: "reasoning_end"; id: string }
    | { type: "tool_input_start"; id: string; name: string }
    | { type: "tool_input_delta"; id: string; delta: string }
    | { type: "tool_input_available"; id: string; name: string; input: unknown }
    | { type: "tool_output_available"; id: string; name: string; summary: string }
    | { type: "tool_output_error"; id: string; name: string; summary: string }
    | { type: "tool_output_denied"; id: string; name: string; summary: string; words?: string }
    | { type: "tool_output_unknown"; id: string; name: string; summary: string }
    | { type: "tool_output_interrupted"; id: string; name: string; summary: string }
    | {
      type: "interaction_request";
      id: string;
      tool_call_id: string;
      kind: InteractionKind;
      name: string;
      payload: unknown;
    }
    | { type: "interaction_resolved"; id: string; tool_call_id: string }
    | { type: "data"; tool_call_id: string; data_type: string; payload: unknown }
    | { type: "usage"; used: number; max: number; source: UsageSource }
    | { type: "compaction_start" }
    | { type: "compaction_end"; mode: CompactionMode; failed: boolean; memo?: string }
    | { type: "retry"; attempt: number; max_attempts: number; delay_ms: number; code: FailureClass }
    | { type: "error"; code: string; message: string }
    | { type: "abort"; reason: AbortReason }
    | { type: "finish"; reason: FinishReason };

export type InteractionKind = "question" | "approval";
export type UsageSource = "reported" | "estimated";
export type CompactionMode = "summary" | "truncate";

/**
 * Why the runtime ended a turn (an `abort` frame).
 */
export type AbortReason
  = | "cancelled"
    | "superseded"
    | "tool_timeout"
    | "audit_unavailable"
    | "shutdown"
    | "internal";

/**
 * How a turn ended (the `finish` frame).
 */
export type FinishReason
  = | "stop"
    | "length"
    | "content_filter"
    | "max_rounds"
    | "error"
    | "aborted";

/**
 * Why a provider request failed (a `retry` frame's code, and an `error` frame's code for a
 * failed turn).
 */
export type FailureClass
  = | "context_overflow"
    | "rate_limited"
    | "overloaded"
    | "server_error"
    | "timeout"
    | "network"
    | "authentication"
    | "permission_denied"
    | "quota_exceeded"
    | "invalid_request"
    | "content_filtered"
    | "empty_response"
    | "truncated"
    | "other";

/**
 * The tool part's state machine (PROTOCOL.md §4).
 */
export type ToolState
  = | "input_streaming"
    | "input_available"
    | "approval_requested"
    | "approval_responded"
    | "output_available"
    | "output_error"
    | "output_denied"
    | "output_unknown"
    | "interrupted";

export type UserPart
  = | { type: "text"; text: string }
    | { type: "image"; src: string };

/**
 * One part of an assistant message, in stream order (PROTOCOL.md §6). The server derives every
 * shape from the transcript; the client produces the same shapes from the frames.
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
      /**
       * The kind of the first card the call showed the user; absent for a call that asked nothing.
       */
      asked?: InteractionKind;
      summary?: string;
      /**
       * What the user said instead of approving (`output_denied` alone).
       */
      words?: string;
    }
    | { type: "data"; tool_call_id: string; data_type: string; payload: unknown }
    | { type: "notice"; code: NoticeCode }
    | { type: "error"; code: string; message: string };

/**
 * Why a turn stopped short, as a notice part: the server's codes (an interruption's cause, or a
 * reply the output limit or the content filter cut), and the client's own verdict when a broken
 * stream left the outcome unknowable. Codes, never prose — the UI's locale renders them.
 */
export type NoticeCode
  = | AbortReason
    | "client_gone"
    | "max_rounds"
    | "length"
    | "content_filter"
    | ClientNoticeCode;

/**
 * The client's own notice: its send's stream broke and the server could not be read back.
 */
export type ClientNoticeCode = "outcome_unknown";

/**
 * One display message — the shape both the reducer and the server produce.
 */
export type UiMessage
  = | { role: "user"; parts: UserPart[] }
    | { role: "assistant"; parts: AssistantPart[] }
    | { role: "compaction"; mode: CompactionMode; memo?: string };

/**
 * The context gauge.
 */
export interface ContextUsage {
  used: number;
  max: number;
  source: UsageSource;
}

/**
 * One inline image attachment on a chat request (base64, no data-URL prefix).
 */
export interface ChatAttachment {
  media_type: string;
  data: string;
}

/**
 * `POST /chat`.
 */
export interface ChatRequest {
  session_id?: string;
  message: string;
  attachments?: ChatAttachment[];
  context?: unknown;
  message_id?: string;
  /**
   * A {@link ModelChoice} id; absent = the default.
   */
  model?: string;
}

/**
 * Every error response (PROTOCOL.md §7).
 */
export interface ErrorBody {
  error: { code: string; message: string };
}

/**
 * One session in a list.
 */
export interface SessionSummary {
  id: string;
  title: string;
  turn_active: boolean;
  created_at: string;
  updated_at: string;
}

/**
 * `GET /sessions` — a page, most recently active first.
 */
export interface SessionList {
  sessions: SessionSummary[];
  next_cursor: string | null;
}

/**
 * A session's context gauge as a read reports it.
 */
export interface SessionContext {
  tokens: number | null;
  window: number | null;
  /**
   * Whether `tokens` is the provider's report or the server's estimate (`null` with no tokens).
   */
  source: UsageSource | null;
}

/**
 * `GET /sessions/{id}?since=` (PROTOCOL.md §7.2).
 */
export interface SessionDetail {
  id: string;
  title: string;
  created_at: string;
  updated_at: string;
  length: number;
  since: number;
  turn_active: boolean;
  turn_message_id: string | null;
  last_message_id: string | null;
  /**
   * The {@link ModelChoice} id the latest reply among `messages` ran on — offered or not any
   * longer; `null` when the read holds no reply.
   */
  model: string | null;
  messages: UiMessage[];
  context: SessionContext;
}

/**
 * `GET /sessions/{id}/messages/{message_id}`: where the user message was recorded — a `404`
 * says the session does not hold it (PROTOCOL.md §7.2 send identity).
 */
export interface MessageRecord {
  position: number;
}

/**
 * `POST /sessions/{id}/compact` (optional): the model the fold is for — the one the session's
 * next turn runs on; absent = the default.
 */
export interface CompactRequest {
  model?: string;
}

/**
 * `POST /sessions/{id}/compact`.
 */
export interface CompactResponse {
  compacted: boolean;
  mode: CompactionMode | null;
  memo: string | null;
  context: SessionContext;
}

/**
 * `POST /sessions/{id}/cancel`: the turn to stop, named by the message that started it.
 */
export interface CancelRequest {
  message_id: string;
}

/**
 * `POST /sessions/{id}/cancel`.
 */
export interface CancelResponse {
  status: "requested" | "idle";
}

/**
 * `POST /sessions/{id}/interactions/{interaction_id}`.
 */
export interface AnswerResponse {
  delivery: "delivered" | "relayed";
}

/**
 * The answer to an interaction card: an approval, a denial — with what the user said instead, where
 * they said it (never blank) — or the answers to its questions.
 */
export type InteractionAnswer
  = | { approved: true }
    | { approved: false; words?: string }
    | { answers: Array<{ question: string; selected: string[] }> };

/**
 * A card awaiting the user, as the client store exposes it.
 */
export interface PendingInteraction {
  id: string;
  toolCallId: string;
  kind: InteractionKind;
  name: string;
  payload: unknown;
}

/**
 * One model users may choose: the deployment's default, or one the operator offers beside it.
 */
export interface ModelChoice {
  /**
   * `provider/model` — what a request names.
   */
  id: string;
  /**
   * What users see: the operator's label, or the model id.
   */
  label: string;
  provider: string;
  model: string;
  /**
   * Whether the model accepts images.
   */
  vision: boolean;
  context_window: number;
}

/**
 * `GET /status`: whether the assistant answers, the models users may choose (empty while it is
 * off), the one a request naming none runs on, and the limits checked before sending.
 */
export interface AssistantStatus {
  enabled: boolean;
  models: ModelChoice[];
  default_model: string | null;
  limits: ClientLimits;
}

/**
 * What the server refuses beyond — checked before sending, so a foreseeable refusal never
 * happens.
 */
export interface ClientLimits {
  /**
   * Characters in one message.
   */
  max_message_chars: number;
  /**
   * Image attachments on one message.
   */
  max_attachments: number;
  /**
   * Bytes of one decoded image attachment.
   */
  max_attachment_bytes: number;
  /**
   * Bytes of one interaction answer (its JSON, UTF-8).
   */
  max_answer_bytes: number;
}

/**
 * The reasoning-effort levels.
 */
export type ReasoningEffort = "minimal" | "low" | "medium" | "high" | "xhigh" | "max";

/**
 * List prices in US dollars per million tokens.
 */
export interface Rates {
  input: number;
  output: number;
  cache_read?: number;
  cache_write?: number;
}

export interface Pricing extends Rates {
  tiers?: Array<Rates & { above_prompt_tokens: number }>;
}

/**
 * Everything the server resolved about a configured model.
 */
export interface ModelProfile {
  window: number;
  max_output?: number;
  supports_vision: boolean;
  /**
   * The configuration's `vision` declaration decided `supports_vision`: neither the provider's
   * report nor the model data says. Where false, the declaration has no effect.
   */
  vision_declared: boolean;
  reasoning: boolean;
  effort_levels?: ReasoningEffort[];
  thinking?: "adaptive" | "budget";
  accepts_temperature?: boolean;
  tool_call?: boolean;
  pricing?: Pricing;
  source: "manual" | "probed" | "catalog" | "exact" | "fuzzy" | "default";
}

/**
 * One provider this build speaks.
 */
export interface ProviderInfo {
  id: string;
  label: string;
  /**
   * Empty for a provider whose operator names the model (an OpenAI-compatible server).
   */
  default_model: string;
  requires_api_key: boolean;
  /**
   * The provider has no endpoint of its own: a configuration names one.
   */
  requires_endpoint: boolean;
  default_context_window: number;
  /**
   * Models are listed from the operator's own server (Ollama, an OpenAI-compatible server).
   */
  local: boolean;
  /**
   * Saving measures the model's facts at the provider.
   */
  probes: boolean;
}

/**
 * One stored provider configuration (the key never leaves the server).
 */
export interface ProviderConfig {
  model: string;
  base_url: string;
  context_window: number | null;
  vision: boolean;
  reasoning_effort: ReasoningEffort | null;
  has_api_key: boolean;
  /**
   * What the configuration still lacks before it can run; `null` when it can.
   */
  missing: ConfigurationGap | null;
  profile: ModelProfile;
}

/**
 * What a stored provider configuration still lacks: its key, its endpoint, or its model.
 */
export type ConfigurationGap = "api_key" | "endpoint" | "model";

/**
 * `GET /config` (admin) — and every configuration change's answer.
 */
export interface ConfigResponse {
  providers: ProviderInfo[];
  enabled: boolean;
  active: string | null;
  configs: Record<string, ProviderConfig>;
  /**
   * The models offered to users beside the default, in order.
   */
  offered: OfferedModel[];
  /**
   * Why a save could not measure the model's facts (the save stands).
   */
  probe_error?: string;
}

/**
 * One model offered to users (admin), resolved on its provider's configuration.
 */
export interface OfferedModel {
  id: string;
  provider: string;
  model: string;
  label: string;
  profile: ModelProfile;
}

/**
 * `PUT /config/offered` (admin): one entry of the whole list — a model on a configured provider,
 * and what users see (absent or empty = the model id).
 */
export interface OfferDraft {
  provider: string;
  model: string;
  label?: string;
}

/**
 * `PUT /config`, `POST /config/test`, `/config/resolve`, `/config/models` (admin): one
 * provider's whole configuration — a save replaces it, and an absent field takes its default
 * (`vision` false, no window or effort override, the provider's model and endpoint). The key is
 * the exception, since it is never read back: `api_key` absent = the stored key (for the stored
 * endpoint only), `""` = none.
 */
export interface ProviderDraft {
  provider: string;
  api_key?: string;
  model?: string;
  base_url?: string;
  context_window?: number | null;
  vision?: boolean;
  reasoning_effort?: ReasoningEffort | null;
}

/**
 * `POST /config/test` (admin).
 */
export interface ConnectionTest {
  ok: boolean;
  latency_ms: number | null;
  error: string | null;
}

/**
 * `POST /config/resolve` (admin).
 */
export interface ResolvedModel {
  model: string;
  profile: ModelProfile;
}

/**
 * One model a configuration could use.
 */
export interface ModelOption {
  id: string;
  name?: string;
  context?: number;
  release_date?: string;
}

/**
 * `POST /config/models` (admin): a listing, or why there is none.
 */
export interface ModelsResponse {
  models: ModelOption[] | null;
  source: "provider" | "catalog" | null;
  error: string | null;
}

export type MemoryScope = "platform" | "scoped";
export type MemoryKind = "fact" | "preference" | "lesson";

/**
 * `GET/PUT /memory/policy` (admin).
 */
export interface MemoryPolicy {
  enabled: boolean;
  platform_cap: number;
  scoped_cap: number;
  entry_max_chars: number;
  inject_budget_bytes: number;
}

/**
 * One durable memory entry (admin).
 */
export interface MemoryEntry {
  id: string;
  scope: MemoryScope;
  scope_key: string | null;
  kind: MemoryKind;
  content: string;
  source_session: string | null;
  disabled: boolean;
  created_at: string;
  updated_at: string;
}

/**
 * Every frame kind and the fields it cannot do without — the table is exhaustive over
 * {@link Frame} by construction (`satisfies`), so a kind added to the union without an entry
 * fails to compile.
 */
const REQUIRED_FIELDS = {
  turn_start: ["session_id", "message_id", "position"],
  step_start: [],
  step_end: [],
  text_start: ["id"],
  text_delta: ["id", "delta"],
  text_end: ["id"],
  reasoning_start: ["id"],
  reasoning_delta: ["id", "delta"],
  reasoning_end: ["id"],
  tool_input_start: ["id", "name"],
  tool_input_delta: ["id", "delta"],
  tool_input_available: ["id", "name", "input"],
  tool_output_available: ["id", "name", "summary"],
  tool_output_error: ["id", "name", "summary"],
  tool_output_denied: ["id", "name", "summary"],
  tool_output_unknown: ["id", "name", "summary"],
  tool_output_interrupted: ["id", "name", "summary"],
  interaction_request: ["id", "tool_call_id", "kind", "name", "payload"],
  interaction_resolved: ["id", "tool_call_id"],
  data: ["tool_call_id", "data_type", "payload"],
  usage: ["used", "max", "source"],
  compaction_start: [],
  compaction_end: ["mode", "failed"],
  retry: ["attempt", "max_attempts", "delay_ms", "code"],
  error: ["code", "message"],
  abort: ["reason"],
  finish: ["reason"]
} satisfies { [Kind in Frame["type"]]: ReadonlyArray<Exclude<keyof Extract<Frame, { type: Kind }>, "type">> };

/**
 * Parse one SSE data payload into a {@link Frame}; `null` for a payload that is not a frame this
 * client knows, whole — a newer server's frame kinds are skipped, not fatal, and a frame missing
 * a field it needs never reaches the reducer.
 */
export function parseFrame(data: string): Frame | null {
  let value: unknown;

  try {
    value = JSON.parse(data);
  } catch {
    return null;
  }

  if (typeof value !== "object" || value === null || !("type" in value) || typeof value.type !== "string") {
    return null;
  }

  // Only the table's own kinds: a kind named like an inherited property (`constructor`) is as
  // unknown as any other.
  if (!Object.hasOwn(REQUIRED_FIELDS, value.type)) {
    return null;
  }

  const required: readonly string[] = (REQUIRED_FIELDS as Record<string, readonly string[]>)[value.type] ?? [];

  return required.every(field => Object.hasOwn(value, field)) ? value as Frame : null;
}
