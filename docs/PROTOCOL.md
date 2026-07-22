# drawboy wire protocol — v1

**Status: shipped.** This document is the versioned contract between a drawboy server (`drawboy-axum`)
and a drawboy client (`@coldsmirk/drawboy-core`). Every frame kind and the full REST surface are
specified here; the golden fixtures under [`protocol/fixtures/`](../protocol/fixtures) are the
executable form of this document — the Rust side writes and verifies them, the TypeScript side
parses the same files, so the two implementations cannot drift silently.

- [1. Transport](#1-transport)
- [2. Design stance](#2-design-stance)
- [3. Stream frames](#3-stream-frames)
- [4. The tool state machine](#4-the-tool-state-machine)
- [5. Interactions](#5-interactions)
- [6. `UiMessage` — the one message shape](#6-uimessage--the-one-message-shape)
- [7. REST surface](#7-rest-surface)
- [8. Limits](#8-limits)
- [9. Reserved / deliberately absent](#9-reserved--deliberately-absent)

## 1. Transport

- **Chat is SSE**: `POST {mount}/chat` answers `text/event-stream` with **data-only frames** — every
  frame is one `data: <json>\n\n` event, no `event:`/`id:` fields. Comment lines (`: keep-alive`)
  may appear and must be ignored.
- Every frame is a JSON object with a snake_case **`type` tag**. Unknown frame types MUST be
  skipped by clients (forward compatibility); unknown *fields* on a known frame must be ignored.
- The protocol version rides a response header on the chat stream and the session detail:
  **`X-Drawboy-Protocol: 1`**. A client seeing a higher major version than it speaks should warn
  and attempt best-effort parsing (additive evolution is the norm; a breaking change bumps the
  header).
- Exactly one **`finish`** frame terminates every stream that got as far as streaming at all —
  including failed and aborted turns (`error` / `abort` frames precede it). A stream that dies
  without `finish` was a transport failure; the client reconciles via
  [send identity](#send-identity) instead of guessing.
- Everything else is plain JSON request/response over the REST surface (§7).

## 2. Design stance

Two deliberate divergences from the Vercel AI SDK's UI Message Stream, which this protocol is
otherwise aligned with (block-scoped streaming, tool part states, one UI message shape):

1. **Sessions are server-authoritative.** The client sends only `session_id` + the new message
   (+ attachments + optional context) — never the conversation history. The server owns the
   transcript (it is the audit record of approval-gated mutations; a client-supplied history could
   silently rewrite what the operator approved), owns context assembly (compaction memo + pruned
   tail), and owns the turn lease that serializes turns across replicas. The AI SDK's
   client-owned-messages model cannot express any of that.
2. **Interactions are first-class.** A parked tool (approval card, `ask_question` card) is its own
   frame (`interaction_request`) rather than a tool-output subtype, and the answer travels over
   REST (`POST {mount}/interactions/{id}`), not the stream: the answer may land on a different
   replica than the one holding the parked tool (the relay port forwards it), and an approval
   re-arms the turn lease before the tool executes — semantics a stream-borne answer channel
   could not carry. `ask_question` elicitation has no AI SDK equivalent at all.

<a id="id-conventions"></a>**Id conventions.** Every resource id on this protocol — session,
message, interaction, memory-entry, tool-call and block ids — is an **opaque string**: compared
by equality, never parsed for structure. Whoever creates the resource mints its id (the server
mints UUID-formatted strings; a client-minted `client_message_id` may be any shape). A
client-supplied id must be non-empty, at most **128 characters**, and free of control
characters — violations are refused with `422`.

## 3. Stream frames

Order within one successful turn:

```
turn_start
  ( step_start
      ( reasoning_start reasoning_delta* reasoning_end
      | text_start text_delta* text_end
      | tool_input_available
        ( interaction_request interaction_resolved? )?
        ( tool_output_available | tool_output_error | tool_output_denied )
      | data
      )*
    step_end
  )*
  ( compaction_start compaction_end usage? )?   # post-turn auto-fold
  usage
finish
```

A pre-send fold (`compaction_start` / `compaction_end` / `usage`) may appear immediately after
`turn_start`, before the first `step_start`.

### 3.1 Turn lifecycle

| frame | payload | meaning |
| --- | --- | --- |
| `turn_start` | `session_id: string`, `message_id: string` | First frame of every turn. Names the session (fresh or existing) and echoes the client-minted message identity (§7.1 send identity). |
| `step_start` | — | One provider round begins (a request to the model). |
| `step_end` | — | The round settled (its tool calls resolved, or the model finished). |
| `finish` | — | Terminal. Always the last frame; exactly one per stream. |
| `error` | `message: string` | The turn failed; `message` is display-ready (provider failures, commit-retry notices). Followed by `finish`. |
| `abort` | `reason: "superseded" \| "stalled" \| "tool_timeout" \| "audit_unavailable"` | The turn was terminated by the runtime, not by a provider failure: another turn claimed the session, the provider stream stalled past its deadline, a tool overran its runtime budget, or the audit store could not record a checkpoint (the turn stops before its next side effect). Machine-readable — the client localizes. Followed by `finish`. |

### 3.2 Block-scoped content

Text and reasoning stream in **blocks addressed by id** — the reducer appends by block id, never
by "extend the trailing segment" heuristics. Ids are opaque strings, unique within one stream.

| frame | payload |
| --- | --- |
| `text_start` | `id` |
| `text_delta` | `id`, `delta: string` |
| `text_end` | `id` |
| `reasoning_start` | `id` |
| `reasoning_delta` | `id`, `delta: string` |
| `reasoning_end` | `id` |

A block is closed by its `*_end` frame or implicitly by the stream ending (clients must finalize
open blocks on `finish`/`error`/`abort`).

### 3.3 Tool frames

| frame | payload |
| --- | --- |
| `tool_input_available` | `id` (tool call id), `name`, `input: json` | The model invoked a tool with complete arguments; execution starts now. |
| `tool_output_available` | `id`, `name`, `summary: string` | The tool succeeded. `summary` is the display-truncated rendering of the result (JSON clipped structurally so it stays valid); the model always reads the full result server-side. |
| `tool_output_error` | `id`, `name`, `summary: string` | The tool result is an error **value** (top-level `error` key — errors never break the turn). |
| `tool_output_denied` | `id`, `name`, `summary: string` | The user denied the approval card; the tool never executed. |

### 3.4 Interaction frames

| frame | payload |
| --- | --- |
| `interaction_request` | `id: string`, `tool_call_id`, `kind: "question" \| "approval"`, `name`, `payload: json` | A tool parked awaiting the user. `tool_call_id` binds it to its tool part exactly (no name matching). Payload shapes in §5. |
| `interaction_resolved` | `id`, `tool_call_id` | The parked tool unparked (an answer arrived — on this or any replica). Clears the card in every view; the following `tool_output_*` frame carries the outcome. |

### 3.5 Gauges, compaction, extensions

| frame | payload |
| --- | --- |
| `usage` | `used: u64`, `max: u32`, `source: "reported" \| "estimated"` | Context-occupancy snapshot: end of every turn, and after each fold. `reported` = provider token accounting; `estimated` = byte-derived local estimate. |
| `compaction_start` | — | A history fold began (pre-send precheck or post-turn auto-fold; manual compaction answers REST instead). |
| `compaction_end` | `mode: "summary" \| "truncate"`, `failed: bool` | The fold settled. `summary` = an LLM memo replaced the folded past; `truncate` = the context watermark advanced without a memo (summarizer failed); `failed: true` = nothing changed. Always exactly one per `compaction_start`. |
| `data` | `data_type: string`, `payload: json` | **Host extension frame.** Host tools stream domain events without forking the protocol; `data_type` is host-defined and namespaced by convention (`notes.saved`). Clients route by `data_type` (`dataRenderers`); unknown types are ignored. Convention shipped with the React kit: `data_type: "sources"` with payload `[{title, url}]` renders as a source list. |

The shape is `{type: "data", data_type, payload}` rather than the AI SDK's `data-*` type pattern:
a closed `type` vocabulary keeps the frame enum a plain tagged union on both sides (serde and TS
discriminated unions alike), with extensibility confined to one declared field.

## 4. The tool state machine

Every tool part moves through these states; the reducer enforces the transitions and the ToolCard
renders one badge per state:

```
input_available ──────────────────────────────┬──> output_available
      │                                       ├──> output_error
      └──> approval_requested ──┬──> approval_responded ──┘ (either)
                                └──────────────────> output_denied
```

- `input_available` — announced, executing (or about to).
- `approval_requested` — an approval `interaction_request` referenced this call.
- `approval_responded` — `interaction_resolved` arrived; executing under an approval.
- `output_available` / `output_error` / `output_denied` — terminal.
- `interrupted` — terminal, assigned by the **client** when the stream ends with the part
  unsettled, and by the **server** when deriving a stored transcript whose call has no recorded
  result. Not a transition of the live machine — the degenerate end every non-terminal state
  falls to when the turn dies.

A question `interaction_request` does not change its tool part's state (the ask_question call
stays `input_available`; its answers arrive as the tool output).

## 5. Interactions

### 5.1 Question payload (`kind: "question"`)

```json
{
  "questions": [
    {
      "question": "Which workspace?",
      "options": [{ "label": "erp", "description": "the ERP workspace" }],
      "multi_select": false
    }
  ]
}
```

Options may be empty (free-text only); the client always offers a free-text choice of its own —
tools must not add a catch-all option. The answer body:

```json
{ "answers": [{ "question": "Which workspace?", "selected": ["erp"] }] }
```

### 5.2 Approval payload (`kind: "approval"`)

`payload` is the pending tool's input verbatim. The answer body:

```json
{ "approved": true }
```

### 5.3 Answer delivery

`POST {mount}/interactions/{id}` with the answer body (≤ 6000 bytes — it must fit a relay
message). `200 {"delivered": true}` = resolved on this replica; `202 {"delivered": false}` =
relayed (or unknown/stale — deliberately indistinguishable, which is what makes double-clicks
idempotent). The real acknowledgement is the `interaction_resolved` + `tool_output_*` frames on
the stream; this endpoint only reports delivery.

Denial is final: the denied tool returns an error value telling the model not to retry, and the
frame is `tool_output_denied` so the UI renders the denial distinctly.

## 6. `UiMessage` — the one message shape

`GET {mount}/sessions/{id}` returns `UiMessage[]`, and the stream reducer produces `UiMessage[]`
— **one shape, two sources, no client-side conversion layer**. A restored conversation renders
identically to the one that streamed.

```ts
type UiMessage =
  | { role: "user"; parts: UserPart[] }
  | { role: "assistant"; parts: AssistantPart[] }
  | { role: "compaction"; parts: [{ type: "text"; text: string }] };

type UserPart =
  | { type: "text"; text: string }
  | { type: "image"; src: string };          // data URL or remote URL

type AssistantPart =
  | { type: "step_start" }                    // round boundary marker
  | { type: "text"; text: string }
  | { type: "reasoning"; text: string }
  | {
      type: "tool";
      tool_call_id: string;
      name: string;
      input: unknown;
      state: ToolState;                       // §4, plus "interrupted"
      summary?: string;                       // present once terminal (except denied-before-run edge)
    };

type ToolState =
  | "input_available" | "approval_requested" | "approval_responded"
  | "output_available" | "output_error" | "output_denied" | "interrupted";
```

- A `compaction` message is the fold marker: its text is the memo (may be empty for a marker
  observed live — the memo is server state and appears on reload).
- Every assistant round begins with a `step_start` part (renderers typically skip the first).
- Messages carry no ids: the transcript is append-only, so positional identity is stable; tool
  parts carry `tool_call_id` where per-part identity matters.
- The **client reducer** additionally appends three ephemeral part shapes the server never
  derives: `{type:"data", data_type, payload}` (host extension frames), `{type:"error",
  message}` (turn failures), and `{type:"notice", code}` (abort reasons and send-reconciliation
  verdicts, localized by the UI). They exist only in live views — data frames and turn-level
  errors are deliberately not persisted (the transcript's interruption markers and tool records
  carry the durable truth).

## 7. REST surface

All paths are relative to the host's mount point (the host nests the router under e.g.
`/v1/assistant`); **auth is host middleware** — drawboy ships none. Errors are
`{"error": string}` with a conventional status (404/409/422/500/503).

### 7.1 Chat

`POST /chat` → SSE (§3). Body:

```json
{
  "session_id": "string | absent = new session",
  "message": "text (may be empty when attachments carry the content)",
  "attachments": [{ "media_type": "image/png", "data": "<base64, no data: prefix>" }],
  "context": { "host-defined": "value" },
  "client_message_id": "string | absent = server-minted"
}
```

- `context` is an opaque JSON value the host's context-document hook interprets (drawboy never
  reads it structurally, except handing it to the host for memory scoping).
- <a id="send-identity"></a>**Send identity**: `client_message_id` is persisted with the turn and
  echoed by the session detail (`turn_message_id` while running, `last_message_id` once the
  message durably committed). A client whose transport died before any frame reconciles by
  comparing ids — never message text. Any generator unique enough for the client's own
  reconciliation works (§2 id conventions bound the shape); the shipped clients mint nanoid.
- Refusals: `503` assistant not configured, `404` unknown session, `409` a turn (or manual
  compaction) holds the session lease, `422` validation (limits, vision).

### 7.2 Sessions

| route | response |
| --- | --- |
| `GET /sessions` | `{"sessions": [{id, title, created_at, updated_at}]}` — lean, newest activity first. |
| `GET /sessions/{id}` | `{id, title, created_at, updated_at, turn_active, turn_message_id, last_message_id, messages: UiMessage[], context: {tokens: u64\|null, window: u32\|null}}` |
| `DELETE /sessions/{id}` | `204`; `409` while a turn lease is live; `404` unknown. |
| `POST /sessions/{id}/compact` | Manual fold. `{"compacted": false}` when nothing to fold, else `{"compacted": true, mode, messages: UiMessage[], context: {tokens, window, source}}`. `409` while a turn runs. |

### 7.3 Interactions

`POST /interactions/{id}` — §5.3.

### 7.4 Status & provider configuration

Mirrors the provider-configuration suite: several providers side by side, one active.

| route | behavior |
| --- | --- |
| `GET /status` | `{enabled, provider, model, vision, context_window}` — the feature probe. |
| `GET /config` | `{providers: [descriptor], source: "database"\|"environment"\|null, enabled, active, configs: {<id>: redacted}}`. Keys never leave the server — reads carry `has_api_key` only. |
| `PUT /config` | Save one provider row. `api_key` is **tri-state**: absent = keep stored, `""` = clear, other = set. |
| `PUT /config/state` | `{enabled?, active?}` — the global toggle and the active-provider pointer (activation requires a usable config). |
| `DELETE /config/provider/{provider}` | Remove one row (clears the pointer if it was active). |
| `POST /config/test` | One real completion against the (possibly unsaved) draft; verdicts are results (`{ok, latency_ms}` / `{ok: false, error}`), never HTTP errors. |
| `POST /config/resolve` | The draft model's context window + vision capability (`{model, window, supports_vision, source}`). |
| `POST /config/models` | The curated live model listing (`{models, source: "provider"\|"catalog"}`, or `{models: null, error}`). |

### 7.5 Memory

| route | behavior |
| --- | --- |
| `GET /memory/config` / `PUT /memory/config` | The memory policy object (caps, entry length, injection budget); PUT validates, never clamps. |
| `GET /memories` | Management view (disabled included), filterable by `scope` / `scope_key`. |
| `POST /memories` | Create (validation + capped insert — the same core the `remember` tool uses). `409` when the bucket is full. |
| `PUT /memories/{id}` | Full-field edit incl. the `disabled` toggle. |
| `DELETE /memories/{id}` | Hard delete (the assistant's own `forget_memory` only soft-disables). |

Memory entries are scoped `"platform"` (deployment-wide) or `"scoped"` (one `scope_key` — the
host's business-scope key), with kind `"fact" | "preference" | "lesson"`.

## 8. Limits

Router defaults (host-configurable, heddle-proven numbers):

| limit | default |
| --- | --- |
| message length | 32 000 chars |
| attachments per message | 8 |
| attachment size | 6 MiB base64 |
| attachment types | png / jpeg / webp / gif, vision-gated |
| interaction answer body | 6 000 bytes |

## 9. Reserved / deliberately absent

- **Tool input streaming** (`tool_input_start` / `tool_input_delta`): reserved. rig 0.38 delivers
  complete tool arguments only; the frame names are reserved so adding streaming later is
  additive.
- **Client-executed tools**: never. Tools run server-side under the audit checkpoint invariant.
- **Client-owned history**: never (§2).
- **Provider adapter layer**: none — rig is the provider layer, server-side.
