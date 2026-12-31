// The wire contract (docs/PROTOCOL.md, version 5), hand-written and fixture-verified: the Rust
// side records real turns (protocol/fixtures/turns/*.json), every frame kind
// (protocol/fixtures/frames.json), and every REST response (protocol/fixtures/rest/*.json); the
// tests here replay the same files, so the two sides cannot drift silently.

/**
 * The protocol version this client speaks.
 */
export const PROTOCOL_VERSION = 5;

/**
 * The response header carrying the server's protocol version — on every response, errors
 * included, so a refusal from drawboy itself is told apart from a gateway's.
 */
export const PROTOCOL_HEADER = "x-drawboy-protocol";

/**
 * One streamed protocol frame (PROTOCOL.md §3).
 */
export type Frame
  = | { type: "interaction_request" } & PendingInteraction
    | DataPart
    | { type: "retry" } & Retry
    | { type: "turn_start"; session_id: string; message_id: string; position: number }
    | { type: "step_start" }
    | { type: "step_end" }
    | { type: "text_start"; id: string }
    | { type: "text_delta"; id: string; delta: string }
    | { type: "text_end"; id: string }
    | { type: "reasoning_start"; id: string }
    | { type: "reasoning_delta"; id: string; delta: string }
    | { type: "reasoning_end"; id: string }
    | { type: "tool_input_start"; tool_call_id: string; name: string }
    | { type: "tool_input_delta"; tool_call_id: string; delta: string }
    | { type: "tool_input_available"; tool_call_id: string; name: string; input: unknown }
    | { type: "tool_output_available"; tool_call_id: string; name: string; output: unknown; clipped?: true; images?: ShownImage[] }
    | { type: "tool_output_error"; tool_call_id: string; name: string; error: unknown; clipped?: true }
    | { type: "tool_output_unknown"; tool_call_id: string; name: string; error?: unknown; clipped?: true }
    | { type: "tool_output_denied"; tool_call_id: string; name: string }
    | { type: "tool_not_executed"; tool_call_id: string; name: string }
    | { type: "interaction_resolved"; tool_call_id: string; interaction_id: string; answer: InteractionAnswer }
    | { type: "usage"; used: number; max: number; source: UsageSource }
    | { type: "compaction_start" }
    | { type: "compaction_end"; mode: CompactionMode; failed: boolean; memo?: string }
    | { type: "error"; code: TurnErrorCode; message: string }
    | { type: "abort"; reason: AbortReason }
    | { type: "finish"; reason: FinishReason };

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
 * A provider request that failed before any output, and is made again.
 */
export interface Retry {
  attempt: number;
  max_attempts: number;
  delay_ms: number;
  code: FailureClass;
}

/**
 * Why a turn failed (an `error` frame, and the part it leaves): its provider request did, or the
 * end of the turn could not be saved — yet, or at all.
 */
export type TurnErrorCode = FailureClass | "commit_pending" | "commit_failed";

/**
 * Why a provider request failed.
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
 * A card a call shows the user, one shape wherever it is spoken of (PROTOCOL.md §5). `answer` is
 * absent while the card waits, and where the turn ended first.
 */
export type Interaction = { id: string } & (
  | { kind: "approval"; input: unknown; answer?: ApprovalAnswer }
  | { kind: "question"; questions: Question[]; answer?: QuestionAnswer }
);

/**
 * What the user answered: the very body that is posted, and what the card keeps.
 */
export type InteractionAnswer = ApprovalAnswer | QuestionAnswer;

/**
 * An approval's answer; a denial says why, where the user gave a reason (never blank).
 */
export type ApprovalAnswer = { approved: true } | { approved: false; reason?: string };

/**
 * A question card's answer: one entry a question, in the card's order.
 */
export interface QuestionAnswer {
  answers: Answer[];
}

export interface Question {
  id: string;
  question: string;
  multi_select: boolean;
  options: QuestionOption[];
}

export interface QuestionOption {
  id: string;
  label: string;
  description?: string;
}

/**
 * One question's answer: the options chosen, by their ids, and what the user typed (never blank).
 */
export interface Answer {
  question_id: string;
  selected: string[];
  text?: string;
}

/**
 * The card that waits, and the call that shows it.
 */
export interface PendingInteraction {
  tool_call_id: string;
  name: string;
  interaction: Interaction;
}

/**
 * One tool call (PROTOCOL.md §4, §6). `output` and `error` are what the call's view is given,
 * `clipped` where that was cut to fit, and `images` those its tool gave beside its output,
 * whichever that is. `interactions` are the cards the call showed, in the order
 * it showed them; absent for a call that asked nothing. Once it has shown an approval, `input` is
 * that approval's: what was approved, and what runs.
 */
export type ToolPart = {
  type: "tool";
  tool_call_id: string;
  name: string;
  input: unknown;
  interactions?: Interaction[];
} & (
  | { state: "input_streaming" | "input_available" | "approval_requested" | "approval_responded" }
  | { state: "output_available"; output: unknown; clipped?: true; images?: ShownImage[] }
  | { state: "output_error"; error: unknown; clipped?: true }
  | { state: "output_unknown"; error?: unknown; clipped?: true }
  | { state: "output_denied" | "not_executed" }
);

export type ToolState = ToolPart["state"];

/**
 * An image as a view draws it.
 */
export interface ShownImage {
  /**
   * A `data:` URL.
   */
  src: string;
}

/**
 * What a running tool gave the view beside its result.
 */
export interface DataPart {
  type: "data";
  tool_call_id: string;
  data_type: string;
  payload: unknown;
}

export type UserPart
  = | { type: "text"; text: string }
    | { type: "image"; src: string };

/**
 * One part of an assistant message, in stream order (PROTOCOL.md §6). The server derives every
 * shape from the transcript; the client produces the same shapes from the frames.
 */
export type AssistantPart
  = | ToolPart
    | DataPart
    | { type: "step_start" }
    | { type: "text"; text: string }
    | { type: "reasoning"; text: string }
    | { type: "notice"; code: NoticeCode }
    | { type: "error"; code: TurnErrorCode; message: string };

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
 * Drawboy's own refusals of a request (PROTOCOL.md §7.1). A host's refusal carries a code of the
 * host's, none of these.
 */
export type RefusalCode
  = | "invalid_request"
    | "unsupported_media_type"
    | "payload_too_large"
    | "unauthenticated"
    | "not_found"
    | "session_busy"
    | "stale_interaction"
    | "model_unavailable"
    | "cancelled"
    | "memory_full"
    | "config_conflict"
    | "not_configured"
    | "invalid_tools"
    | "host_unavailable"
    | "shutting_down"
    | "storage_unavailable"
    | "storage_error"
    | "unreadable_session"
    | "internal";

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
  /**
   * Taken from the first message; `null` where it gave none.
   */
  title: string | null;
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
 * `GET /sessions/{id}?since=` (PROTOCOL.md §7.3).
 */
export interface SessionDetail {
  id: string;
  /**
   * Taken from the first message; `null` where it gave none.
   */
  title: string | null;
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
 * next turn runs on, absent = the default — and the opaque host context it is asked with.
 */
export interface CompactRequest {
  model?: string;
  context?: unknown;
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
  /**
   * The provider's id, and what its operator calls it: two of them may offer one model.
   */
  provider: string;
  provider_label: string;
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
 * One kind of provider this build speaks.
 */
export interface ProviderKindInfo {
  kind: string;
  label: string;
  /**
   * Empty for a kind whose operator names the model (an OpenAI-compatible server).
   */
  default_model: string;
  requires_api_key: boolean;
  /**
   * The kind has no endpoint of its own: a configuration names one.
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
 * One provider an operator set up, by an id of its own; `kind` is what it speaks (one of
 * {@link ProviderKindInfo}), and never changes. The key never leaves the server.
 */
export interface ProviderConfig {
  id: string;
  kind: string;
  label: string;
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
  kinds: ProviderKindInfo[];
  enabled: boolean;
  /**
   * The id of the provider whose model is the default.
   */
  active: string | null;
  providers: ProviderConfig[];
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
 * `PUT /config/providers/{id}` (admin): one provider's whole configuration — a save replaces it,
 * and an absent field takes its default (`vision` false, no window or effort override, the kind's
 * label, model and endpoint). The key is the exception, since it is never read back: `api_key` absent =
 * the stored key (for the stored endpoint only), `""` = none.
 */
export interface ProviderDraft {
  kind: string;
  label?: string;
  api_key?: string;
  model?: string;
  base_url?: string;
  context_window?: number | null;
  vision?: boolean;
  reasoning_effort?: ReasoningEffort | null;
}

/**
 * `POST /config/test`, `/config/resolve`, `/config/models` (admin): a configuration tried before it
 * is saved; `id` names the stored provider whose key it may use.
 */
export interface ProviderTrial extends ProviderDraft {
  id?: string;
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

export type MemoryScope = "global" | "scoped";
export type MemoryKind = "fact" | "preference" | "lesson";

/**
 * `GET/PUT /memory/policy` (admin).
 */
export interface MemoryPolicy {
  enabled: boolean;
  global_cap: number;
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
  tool_input_start: ["tool_call_id", "name"],
  tool_input_delta: ["tool_call_id", "delta"],
  tool_input_available: ["tool_call_id", "name", "input"],
  tool_output_available: ["tool_call_id", "name", "output"],
  tool_output_error: ["tool_call_id", "name", "error"],
  tool_output_unknown: ["tool_call_id", "name"],
  tool_output_denied: ["tool_call_id", "name"],
  tool_not_executed: ["tool_call_id", "name"],
  interaction_request: ["tool_call_id", "name", "interaction"],
  interaction_resolved: ["tool_call_id", "interaction_id", "answer"],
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
