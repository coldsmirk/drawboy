# drawboy wire protocol — v5

**Status: current.** This document is the versioned contract between a drawboy server
(`drawboy-axum` over `drawboy-host`) and a drawboy client (`@coldsmirk/drawboy-core`). Every frame
kind, the `UiMessage` shape, and the full REST surface are specified here. The golden fixtures
under [`protocol/fixtures/`](../protocol/fixtures) are its executable form: the Rust side records
them from real runs (every frame kind in `frames.json`, whole turns over HTTP in `turns/`, every
REST answer in `rest/`), and the TypeScript side replays the same files — the recorded turns must
reduce to exactly the messages the server derived — so the two implementations cannot drift
silently. Regenerate deliberately with `UPDATE_PROTOCOL_FIXTURES=1 cargo test`.

- [1. Transport](#1-transport)
- [2. Design stance](#2-design-stance)
- [3. Stream frames](#3-stream-frames)
- [4. The tool state machine](#4-the-tool-state-machine)
- [5. Interactions](#5-interactions)
- [6. `UiMessage` — the one message shape](#6-uimessage--the-one-message-shape)
- [7. REST surface](#7-rest-surface)
- [8. Limits](#8-limits)
- [9. Evolution, and what is deliberately absent](#9-evolution-and-what-is-deliberately-absent)

## 1. Transport

- **Chat is SSE.** `POST {chat mount}/chat` answers `text/event-stream` with **data-only frames**:
  every frame is one `data: <json>` event, no `event:`/`id:` fields. Comment lines
  (`: keep-alive`) may appear and are ignored. Lines end in LF, CR, or CRLF.
- Every frame is a JSON object with a snake_case **`type` tag**. A client skips a frame whose type
  it does not know (forward compatibility), and a frame missing a field its type requires
  (§3); it ignores unknown fields on a known frame.
- **Every response carries `x-drawboy-protocol: 5`** — the stream, every JSON answer, and every
  error. A client that sees another version warns once. Because drawboy's own refusals carry the
  header, a client tells them apart from a gateway's (§7.2 refusals).
- Exactly one **`finish`** frame terminates every stream that reached the turn at all —
  including failed and aborted turns (`error` / `abort` precede it). A stream that ends without
  `finish` broke in transport: the client reads the session back instead of guessing (§7.2 send
  identity).
- Everything else is JSON request/response over the REST surface (§7). Request bodies refuse
  unknown fields: a misspelled field is an error, never a silent default.

## 2. Design stance

The protocol follows the Vercel AI SDK's UI Message Stream where it can (block-scoped streaming,
tool part states, one UI message shape) and departs from it deliberately in three places:

1. **Sessions are server-authoritative.** The client sends only the session id and the new
   message (+ attachments + an optional context value) — never the conversation. The server owns
   the transcript (it is the audit record of approval-gated side effects; a client-supplied
   history could rewrite what was approved), owns context assembly (fold memo + tail), and owns
   the turn lease that serializes turns across replicas.
2. **Interactions are first-class.** A card the user answers (an approval, questions) is its own
   frame (`interaction_request`), and the answer travels over REST — it may land on a replica
   other than the one holding the parked tool (the relay forwards it), and an approval re-arms
   the turn lease before the tool runs, which a stream-borne answer could not carry.
3. **Two mounts, two audiences.** The host mounts the **chat router** behind its user
   authentication and the **admin router** behind its operator authorization. Every chat route
   acts for the *principal* the host's middleware attached to the request and touches only that
   principal's sessions — another principal's session is indistinguishable from a missing one
   (`404`). A chat request without a principal is refused with `401`. The admin router
   configures providers and durable memory for the whole deployment.

<a id="id-conventions"></a>**Ids.** Every id — session, message, interaction, memory entry, tool
call, block — is an **opaque string**, compared by equality and never parsed. Whoever creates the
resource mints its id. A client may mint a **new session's id** and **its message ids** (so a send
whose answer is lost stays reconcilable); a client-supplied id must be non-empty, at most
**128 characters**, and free of control characters, or the request is refused with `422`.

## 3. Stream frames

### 3.1 Order

One turn's frames, in order (`?` optional, `*` repeated, `|` alternatives):

```
turn_start
fold?                                  # the first request would not fit the context
( retry*                               # a request failed transiently before any output
  ( fold retry* )?                     # it overflowed the window: fold once, then retry
  step                                 # one provider round that produced output
  fold?                                # the next request would not fit
)*
( error | abort )?                     # why the turn stopped short (§3.2)
fold?                                  # the post-turn fold (a finished turn only)
usage
( error | abort )?                     # the commit's verdict (§3.2)
finish

step       := step_start ( text | reasoning | tool_input )* tool_run* step_end
text       := text_start text_delta* text_end
reasoning  := reasoning_start reasoning_delta* reasoning_end
tool_input := tool_input_start? tool_input_delta* tool_input_available
tool_run   := ( interaction_request interaction_resolved? | data )*
              ( tool_output_available | tool_output_error | tool_output_unknown
              | tool_output_denied | tool_not_executed )
fold       := compaction_start compaction_end usage?     # the gauge, when the fold landed
```

A round that produced no visible output (it failed before its first token) opens no step. A round
the turn stopped in the middle of still closes its open block and its step before the verdict.

### 3.2 Turn lifecycle

| frame | payload | meaning |
| --- | --- | --- |
| `turn_start` | `session_id`, `message_id`, `position: u32` | First frame of every turn: the session (fresh or existing), the send identity (§7.2), and the transcript position of the turn's first entry — `GET /sessions/{id}?since=<position>` reads back exactly this turn. |
| `step_start` | — | One provider round's output begins. |
| `step_end` | — | The round settled: the model finished, or every tool call it made has an outcome. |
| `retry` | `attempt`, `max_attempts`, `delay_ms`, `code: FailureClass` | A provider request failed transiently before producing output; it is retried after `delay_ms`. |
| `error` | `code: TurnErrorCode`, `message: string` | The turn failed. A view says it by its `code`, in its own words; `message` is English, for whoever diagnoses. |
| `abort` | `reason: AbortReason` | The runtime terminated the turn — machine-readable; the client localizes. |
| `finish` | `reason: FinishReason` | Terminal: always the last frame, exactly one per stream. |

`AbortReason`: `cancelled` (the user stopped it), `superseded` (another turn took the session's
lease), `tool_timeout` (a tool overran its budget — its side effect may have happened),
`audit_unavailable` (a durable checkpoint could not be written; the turn stopped before its next
side effect), `shutdown` (the server is stopping), `internal` (an unexpected failure inside the
server). A client that went away gets no `abort` — nobody is listening.

`FinishReason`: `stop` (the model finished), `length` (the output limit cut the reply),
`content_filter` (the provider's filter stopped it), `max_rounds` (the turn reached its round
limit), `error` (an `error` preceded), `aborted` (an `abort` preceded).

`TurnErrorCode`: a `FailureClass` (the provider request failed), `commit_pending` (storage is
unavailable: the end of the turn is saved in the background), or `commit_failed` (storage refused
it: what the turn recorded before its end stands).

`FailureClass`: `context_overflow`, `rate_limited`, `overloaded`, `server_error`, `timeout`,
`network`, `authentication`, `permission_denied`, `quota_exceeded`, `invalid_request`,
`content_filtered`, `empty_response`, `truncated`, `other`.

### 3.3 Blocks

Text and reasoning stream in **blocks addressed by id** — the reducer appends by block id, never
by "extend the last segment" heuristics. Block ids are unique within a stream.

| frame | payload |
| --- | --- |
| `text_start` / `reasoning_start` | `id` |
| `text_delta` / `reasoning_delta` | `id`, `delta: string` |
| `text_end` / `reasoning_end` | `id` |

### 3.4 Tool calls

Tool call ids are drawboy's own — minted per call, unique within a session (the provider's ids
are kept aside for replaying the call to it) — so every tool frame addresses its part exactly.

| frame | payload | meaning |
| --- | --- | --- |
| `tool_input_start` | `tool_call_id`, `name` | The model began a call; its arguments stream next. |
| `tool_input_delta` | `tool_call_id`, `delta: string` | A fragment of the arguments' raw text (display only). |
| `tool_input_available` | `tool_call_id`, `name`, `input: json` | The call is complete. Calls run in order once the round's stream ends. |
| `tool_output_available` | `tool_call_id`, `name`, `output: json`, `clipped?: true`, `images?: ShownImage[]` | The tool succeeded. `images` are those it gave beside its output. |
| `tool_output_error` | `tool_call_id`, `name`, `error: json`, `clipped?: true` | The tool failed, or its input was refused before it ran (errors never break the turn). |
| `tool_output_unknown` | `tool_call_id`, `name`, `error?: json`, `clipped?: true` | The call may have taken effect: its tool says so, with an `error`, or its end was never observed, with none. |
| `tool_output_denied` | `tool_call_id`, `name` | The user denied the approval card; the tool never ran. The denial is final and wire-distinct; what they said in it is the card's answer (§3.5). |
| `tool_not_executed` | `tool_call_id`, `name` | The turn ended before the call ran: it changed nothing. |

`output` and `error` are what the call's **view** is given, as JSON values: what the tool gives its
view in their place, where it gives one (a count for a long list; a `null` that shows the reader
nothing), else the output or the error itself. An `error` is a text, or an object of the host's own
whose `message`, where it has one, is its text. The value is at most 16 KiB of JSON: a longer one is
cut — lists and texts shortened from their end, then members left out — and `clipped: true` stands
beside it; nothing is ever written into it. The model reads the whole, whatever the view is given.
`images` are the tool's, in the order it gave them, each whole and at most 4 MiB, whatever stands in
the place of the output; absent where it gave none. The model sees the same ones, where it reads
images. What drawboy tells the model of a call that was denied, never ran, or ended unseen is not
sent.

### 3.5 Interactions

| frame | payload | meaning |
| --- | --- | --- |
| `interaction_request` | `tool_call_id`, `name`, `interaction: Interaction` | The call waits on the user. `interaction` is the card (§5), without an `answer`. |
| `interaction_resolved` | `tool_call_id`, `interaction_id`, `answer: InteractionAnswer` | The card has its answer, given on this replica or another: the very body that was posted. Clears the card in every view; the frame that tells the call's end follows. |

A call shows its cards one at a time.

### 3.6 Data, gauges, compaction

| frame | payload | meaning |
| --- | --- | --- |
| `data` | `tool_call_id`, `data_type: string`, `payload: json` | A host extension part a running tool emitted. It is persisted with the call's result and renders right after the call's tool part. `data_type` is host-defined (namespace it: `notes.saved`); clients route by it and ignore types they do not render. The React kit ships one convention: `sources`, a `[{title, url}]` list. |
| `usage` | `used: u64`, `max: u32`, `source: "reported" \| "estimated"` | The context gauge: after every fold, and at the end of every turn. `reported` is the provider's accounting; `estimated` a local estimate. |
| `compaction_start` | — | A fold of the context began. |
| `compaction_end` | `mode: "summary" \| "truncate"`, `failed: bool`, `memo?: string` | The fold settled — exactly one per `compaction_start`. `summary`: a memo now stands in for the folded past (`memo` carries it); `truncate`: the watermark advanced without a memo (the summarizer failed); `failed`: the fold was abandoned (the turn stopped mid-fold) and nothing changed. A context with nothing to fold emits no fold frames at all. |

The data frame is `{type: "data", data_type, payload}` rather than the AI SDK's `data-*` type
pattern: a closed `type` vocabulary keeps the frame enum a plain tagged union on both sides, with
extensibility confined to one declared field.

## 4. The tool state machine

```
input_streaming ──> input_available ──┬──────────────────────────────┬──> output_available
                                      │                              ├──> output_error
                                      └──> approval_requested ──┬──> approval_responded ──┘
                                                                └──> output_denied
                        (any non-terminal state) ──> output_unknown | not_executed
```

- `input_streaming` — the model is still writing the call (live only; `input` is `null`).
- `input_available` — the call is complete, executing or about to.
- `approval_requested` — an approval card for this call is waiting.
- `approval_responded` — the card was approved; executing.
- `output_available` / `output_error` / `output_denied` — terminal: the call ran, ran and failed (or
  was refused before it ran), was declined.
- `output_unknown` — terminal: the call may have changed something, and nobody can say.
- `not_executed` — terminal: the turn ended before the call ran. It changed nothing.

A question card leaves its tool part in `input_available` (the answers arrive as its output). Every
card a call shows joins its part's `interactions` (§6), and its answer joins the card. A stream that
breaks leaves nothing spinning: the client reads the server's record (§7.2), in which every call has
an outcome.

## 5. Interactions

One shape, wherever a card is spoken of — the frame that announces it, the call's part, the record,
the journal of the card a turn waits on:

```ts
type Interaction = { id: string } & (
  | { kind: "approval"; input: unknown; answer?: ApprovalAnswer }
  | { kind: "question"; questions: Question[]; answer?: QuestionAnswer });

type InteractionAnswer = ApprovalAnswer | QuestionAnswer;            // the very body that is posted
type ApprovalAnswer = { approved: true } | { approved: false; reason?: string };
type QuestionAnswer = { answers: Answer[] };

interface Question { id: string; question: string; multi_select: boolean; options: QuestionOption[] }
interface QuestionOption { id: string; label: string; description?: string }
interface Answer { question_id: string; selected: string[]; text?: string }
```

`answer` is absent while the card waits, and where the turn ended first.

### 5.1 Question cards

`options` may be empty (free text only); the client always offers a free-text choice of its own, so
tools do not add a catch-all option. Ids tell questions and options apart from what is read: a
question's is unique on its card, an option's in its question. An answer holds one entry a question,
in the card's order: `selected` names the options chosen by their ids, each once and at most one
where `multi_select` is `false`; `text` is what the user typed, never blank. An entry chooses, or
types, or both.

```json
{ "answers": [{ "question_id": "q1", "selected": ["o2"] },
              { "question_id": "q2", "selected": [], "text": "Friday, if it fits" }] }
```

### 5.2 Approval cards

`input` is what the card shows and what runs: the model's input as its tool takes it, which may not
be what the model wrote (a number it sent as text, whitespace its tool trims). From then on it is
the call's `input` in every view (§6). The answer:

```json
{ "approved": true }
```

or, to decline — with the reason, where the user gives one:

```json
{ "approved": false, "reason": "Three days, not two." }
```

A `reason` goes with a denial alone, and is never blank: there is no conditional approval — a call
runs as it was shown or not at all. A denied call never runs; the frame is `tool_output_denied`, and
the turn goes on. Without a reason the denial is final: the model is told not to retry. With one, the
model reads the denial and the reason as the user's latest words, in the same turn: it may make the
call again with the change they ask for, which asks on a card of its own. The reason is recorded with
the card, reaches every provider the conversation is replayed to in full, and is read by a fold as
the user's own words.

### 5.3 Delivery

`POST /sessions/{session_id}/interactions/{interaction_id}` with an `InteractionAnswer`. It is
judged against its card: of the card's kind, and of what the card asks (§5.1, §5.2). Anything else
is `422 invalid_request`, and the card waits on. The answer's JSON is at most **6 000 bytes** (UTF-8)
— it travels through the relay. `200 {"delivery": "delivered"}`: the card waited on this replica;
`200 {"delivery": "relayed"}`: it was handed to the replica running the turn. `409
stale_interaction`: no card with this id waits (answered already, or its turn ended). The running
turn records the card, whole, before announcing it, so every replica judges an answer against the
same card: the verdicts are the same wherever the answer lands. The acknowledgement that counts is on
the stream — `interaction_resolved` with the answer that counted, then the call's outcome. Until it
arrives a client keeps the card as it is, taking no second answer. A request that broke off with no
verdict says nothing of whether the answer landed: the client may send it again, to the same card,
which takes one answer. A `409 stale_interaction` says only that no card waits, to the first sending
as to a later one: the card may have taken this very answer, sent before or given in another view, or
the turn may have ended. So the stream tells, or, where it broke, the turn's record: the card with its
`answer`, or with none.

## 6. `UiMessage` — the one message shape

`GET /sessions/{id}` returns `UiMessage[]`, and the client's reducer turns the stream into
`UiMessage[]` — **one shape, two sources**. Both follow the same rules, so a restored conversation
renders exactly as it streamed; the recorded fixtures assert it for every kind of turn.

```ts
type UiMessage =
  | { role: "user"; parts: UserPart[] }
  | { role: "assistant"; parts: AssistantPart[] }
  | { role: "compaction"; mode: "summary" | "truncate"; memo?: string };

type UserPart =
  | { type: "text"; text: string }
  | { type: "image"; src: string };              // a data: URL

interface ShownImage { src: string }             // a data: URL

type AssistantPart =
  | { type: "step_start" }                        // a round that produced output
  | { type: "text"; text: string }
  | { type: "reasoning"; text: string }
  | ToolPart
  | { type: "data"; tool_call_id: string; data_type: string; payload: unknown }
  | { type: "notice"; code: NoticeCode }          // why the reply stopped short
  | { type: "error"; code: TurnErrorCode; message: string };  // the turn failed

type ToolPart = { type: "tool"; tool_call_id: string; name: string; input: unknown; interactions?: Interaction[] } & (
  | { state: "input_streaming" | "input_available" | "approval_requested" | "approval_responded" }
  | { state: "output_available"; output: unknown; clipped?: true; images?: ShownImage[] }
  | { state: "output_error"; error: unknown; clipped?: true }
  | { state: "output_unknown"; error?: unknown; clipped?: true }
  | { state: "output_denied" | "not_executed" });

type NoticeCode =
  | AbortReason | "client_gone" | "max_rounds" | "length" | "content_filter"
  | "outcome_unknown";                            // client-only: §7.2
```

- A user entry is a user message. A turn's rounds merge into **one assistant message**: each round
  with output opens with `step_start`, its parts follow in stream order, a tool part carries its
  recorded outcome's state and what its view is given (§3.4), and the call's data parts follow it.
- A tool part's `interactions` are the cards the call showed the user, in the order it showed them,
  each with the answer it got; absent for a call that asked nothing. Once the call has shown an
  approval, the part's `input` is that approval's.
- A round that stopped short ends with a `notice` (its cause) or an `error` (a provider failure).
- A fold renders as a `compaction` message at its seam: before the turn's message when the fold
  preceded any output, after the output when it came later.
- Messages carry no ids: the transcript is append-only, so position is identity within a session;
  tool and data parts carry `tool_call_id`.
- `outcome_unknown` is the one part the server never derives: the client's verdict when a broken
  stream left it unable to read the session back.

## 7. REST surface

Paths are relative to where the host mounts each router (e.g. `/assistant` and
`/assistant/admin`). Authentication is the host's middleware; drawboy ships none.

### 7.1 Errors

Every error answers

```json
{ "error": { "code": "session_busy", "message": "a turn is already running for this session" } }
```

with a conventional status. `code` is stable and machine-readable; `message` says the same to whoever
reads a log, in English — but for a host's own refusal, whose words are written for the user.

| status | codes |
| --- | --- |
| `400` / `415` | `invalid_request` (malformed JSON), `unsupported_media_type` |
| `401` | `unauthenticated` — no principal on a chat request |
| `404` | `not_found` |
| `409` | `session_busy`, `stale_interaction`, `memory_full`, `model_unavailable` (a model that is not offered — any longer), `config_conflict` (a provider save that raced another one — §7.5), `cancelled` (a turn stopped before it began) |
| `413` | `payload_too_large` |
| `422` | `invalid_request` — validation (limits, ids, unknown fields, answer shapes) |
| `500` | `internal`, `storage_error`, `unreadable_session` (a transcript this server version cannot read), `invalid_tools` (the host's tools cannot serve a turn) |
| `503` | `not_configured`, `storage_unavailable`, `shutting_down`, `host_unavailable` (the host failed to decide on the request) |

<a id="host-refusals"></a>**A host's own refusal.** The host decides on every turn and every manual
compaction before anything is recorded or sent, and may refuse: `422` (the client's `context` makes
no sense to it), `403` (the caller may not), `409` (the state it keeps does not allow it), or `429`
(done too often, or used up). Such an answer carries **the host's code, which is none of the
above**, and the host's words. So a client shows the `message` of a code it does not know as it
stands. A refusal of the host's, and its failure to decide (`503 host_unavailable`), may carry
`Retry-After`, in seconds. A scoped memory entry may be refused in the same
way (§7.6).

### 7.2 Chat

`POST /chat` → SSE (§3). Body:

```json
{
  "session_id": "absent = a new session with a server-minted id",
  "message": "text (may be empty when attachments carry the content)",
  "attachments": [{ "media_type": "image/png", "data": "<base64, no data: prefix>" }],
  "context": "any JSON value, for the host",
  "message_id": "absent = server-minted",
  "model": "a model's id from GET /status (provider/model); absent = the default"
}
```

- `session_id` names an existing session of the caller's, or — when no such session exists — the
  new session to create under that id. An id another principal holds is `404`.
- `context` is opaque to drawboy: the host reads it as it prepares the turn, and trusts nothing it
  says.
- `model` names one of the models `GET /status` lists (§7.4); one that is not offered — never
  was, or was withdrawn after the client read the status — is `409 model_unavailable`, and the
  client reads the status again. Absent, the turn runs on the default.
- Attachments must be PNG, JPEG, WebP, or GIF whose bytes match the declared type, and the model
  the turn runs on must accept images. Every image of the message reaches the model; only older
  images beyond the newest few, a user's and a tool's, are left out of later requests.
- <a id="send-identity"></a>**Send identity.** The message id is recorded with the turn and echoed
  by the session detail: `turn_message_id` while the turn runs, `last_message_id` once the message
  is durably recorded. A client whose send got no answer reads the session and compares ids —
  never text — before deciding the send was lost; when neither names its message (another tab's
  turn may have followed it), it asks `GET /sessions/{id}/messages/{message_id}` (§7.3): only a
  `404` there says the message was never recorded.
- **Refusals** happen before the turn exists — nothing of it is recorded, and a session it would have
  created does not exist (the turn's first act, once its stream has started, is to record the
  message) — and carry the protocol header: `401`, `403`, `404`, `409`, `413`, `422`, `429`, `500`,
  `503` (§7.1). `409 session_busy` says that a turn, or a manual compaction, holds the session. The
  answer may take as long as the host takes to decide; a client that goes away meanwhile ends the
  wait. A `5xx` *without* the header came from something in front of drawboy and says nothing about
  the turn: the client reads the session back.

### 7.3 Sessions

| route | answer |
| --- | --- |
| `GET /sessions?limit=&cursor=` | `{"sessions": [{id, title, turn_active, created_at, updated_at}], "next_cursor": string \| null}` — the caller's sessions, most recently active first. `title` is taken from the first message; `null` where it gave none (an image alone). `limit` defaults to 50 (at most `max_page`); `next_cursor` is opaque. |
| `GET /sessions/{id}?since=` | `{id, title, created_at, updated_at, length, since, turn_active, turn_message_id, last_message_id, model, messages: UiMessage[], context: {tokens, window, source}}`. `since` (a `turn_start` position, default `0`) reads the transcript from that turn on; any other position is `422`. `length` counts the entries recorded — a running turn's checkpoints included (each one whole: a call the turn has not run yet reads as not executed until a later checkpoint says otherwise). `model` is the id of the model the latest reply the read holds ran on — whether or not it is still offered; `null` when the read holds no reply: a client opening the conversation picks it again while it is offered. |
| `GET /sessions/{id}/messages/{message_id}` | `{"position": number}` — where the user message was recorded; `404` when the session does not hold it (or there is no such session). |
| `DELETE /sessions/{id}` | `204`; `409 session_busy` while a turn runs. |
| `POST /sessions/{id}/compact` | Fold the context now: `{compacted, mode, memo, context}` — `compacted: false` (nothing to fold) with `mode`/`memo` `null`. `409` while a turn runs. The optional JSON body is `{"model"?: string, "context"?: any}`: `model` names the model the fold is sized for (and that writes the memo) — the one the session's next turn runs on; without it, the default; `context` is for the host, as a chat request's is. `409 model_unavailable` when it is not offered. The host may refuse it as it refuses a turn (§7.1). |
| `POST /sessions/{id}/cancel` | Body `{"message_id": string}`: the turn to stop, named by the message that started it (the send's own id, or `turn_message_id` for a turn the client watches). Stops that turn on whichever replica runs it: `{"status": "requested"}`, or `{"status": "idle"}` when it does not run — it ended, or another turn runs now: a late stop never stops the next turn. The turn ends with `abort: cancelled`. It finds a turn the host is still deciding on as well (§7.2): `/chat` then answers `409 cancelled`. So a client that minted both ids stops a send at once, before its `turn_start`; `idle` or `404` then says only that the turn is not there yet, and the client asks again as `turn_start` arrives. It keeps reading meanwhile: a dropped stream reads as a client that left (`client_gone`), not a stop. |
| `POST /sessions/{id}/interactions/{interaction_id}` | Answer a card — §5.3. |

`context.tokens` is the occupancy after the latest turn (`source` says reported or estimated);
`context.window` the window of the model the session continues on — its latest reply's while that
one is offered, the default's otherwise (a compaction's answer: the model it was sized for); each
is `null` when unknown.

### 7.4 Status

`GET /status` → `{enabled, models, default_model, limits}` — whether the assistant answers, the
models the user may choose, the one a request naming none runs on, and the limits a client checks
before sending (§8): `{max_message_chars, max_attachments, max_attachment_bytes,
max_answer_bytes}`.

`models` is `[{id, label, provider, provider_label, model, vision, context_window}]`: the
deployment's default — the active provider's configured model — and the models the operator offers
beside it (§7.5), in the operator's order (the default first when the operator did not list it);
where the host names its model in code, that one alone. `id` is `provider/model` (the first slash
separates them: provider ids hold none); `label` is what users see (the operator's, or the model
id); `provider_label` what they read for its provider, which tells apart two providers offering one
model; `vision` whether the model accepts images; `context_window` its window. While the assistant is off, `enabled` is `false`, `models` empty, and `default_model`
`null`.

### 7.5 Admin: providers

These routes stand where an operator manages the models; where the host names its model in code there
are none (`404`).

A provider is what an operator set up, by an `id` of its own; its `kind` is what it speaks
(`anthropic`, `openai_compatible`, …), and several may be of one kind. An id is at most 128
characters, not empty, and holds no `/`. A stored provider's kind never changes. Several providers
stand side by side, one active: its configured model is the deployment's default. Beside it the
operator may offer users more models, each riding a configured provider — that provider's endpoint,
key, and settings, with the model's own facts measured at that endpoint when the list is saved — and
again when a save moves the provider to another endpoint (facts from another endpoint are not used).
API keys never leave the server — reads carry `has_api_key` only.

| route | behavior |
| --- | --- |
| `GET /config` | `{kinds: [ProviderKind], enabled, active, providers: [Provider], offered: [OfferedModel]}`; `active` is a provider's id, or `null`. |
| `PUT /config/providers/{id}` | Save one provider, new or stored, from a `ProviderDraft`; saving measures the model's facts at the provider where it reports them (`probes`) — and those of the models offered on it, when the save moves it to another endpoint. Answers the `GET /config` shape, plus `probe_error` when measuring failed (the save stands). `409 config_conflict` when a save keeping the stored key finds the provider changed by another save meanwhile: nothing was written. |
| `DELETE /config/providers/{id}` | Remove one provider's configuration — and the models offered on it. Answers the `GET /config` shape. |
| `PUT /config/state` | `{enabled?, active?}` — the switch, and the active provider's id. |
| `PUT /config/offered` | `{"models": [{provider, model, label?}]}` — replace the models offered to users beside the default, in order; `[]` offers the default alone. Each names, by its id, a configured provider that has its key (where it needs one), once; an absent or empty `label` is the model id. Saving measures each model's facts at its provider where it reports them. Answers the `GET /config` shape, plus `probe_error` when measuring failed (the save stands). |
| `POST /config/test` | One real completion with a (possibly unsaved) draft: `{ok, latency_ms, error}` — a verdict, never an HTTP error. |
| `POST /config/resolve` | `{model, profile}` — what a draft resolves to. |
| `POST /config/models` | `{models: [{id, name?, context?, release_date?}] \| null, source: "provider" \| "catalog" \| null, error}` — a listing, or why there is none. |

- `ProviderKind` = `{kind, label, default_model, requires_api_key, requires_endpoint,
  default_context_window, local, probes}` — `default_model` empty and `requires_endpoint` true for a
  kind with no models or endpoint of its own (`openai_compatible`: any server speaking OpenAI's Chat
  Completions API), `local` true where the models are listed from the operator's own server.
- `Provider` = `{id, kind, label, model, base_url, context_window, vision, reasoning_effort,
  has_api_key, missing, profile}` — `label` being the operator's, or the kind's where they gave none;
  `missing` what the configuration still lacks before it can run — `"api_key"`, `"endpoint"`, or
  `"model"` — or `null`; `profile` the resolved model profile (window, max output, vision — with
  `vision_declared` true where the configuration's `vision` decided it, neither the provider's report
  nor the model data saying —, reasoning, effort levels, pricing, source).
- `OfferedModel` = `{id, provider, model, label, profile}`, in the operator's order.
- `ProviderDraft` = `{kind, label?, api_key?, model?, base_url?, context_window?, vision?,
  reasoning_effort?}` — the whole configuration: a save replaces it, and an absent field takes its
  default (`label` `""` = the kind's, `model`/`base_url` `""` = the kind's,
  `context_window`/`reasoning_effort` `null` = no override, `vision` `false`). The one exception is
  the key, which a client can never read back: `api_key` absent = the stored key, `""` = none,
  anything else = that key. The three trials (`test`, `resolve`, `models`) take the same draft with an
  optional `id`: the stored provider it is of, whose key it may use. **The stored key is only ever
  sent to the stored endpoint**: a draft that changes `base_url` must bring its own key (`422`
  otherwise).

### 7.6 Admin: memory

These routes stand where the assistant keeps memory (`404` otherwise).

| route | behavior |
| --- | --- |
| `GET /memory/policy` / `PUT /memory/policy` | `{enabled, global_cap, scoped_cap, entry_max_chars, inject_budget_bytes}`; `PUT` validates, never clamps. |
| `GET /memories?scope=&scope_key=` | `{"memories": [MemoryEntry]}` — disabled entries included. |
| `POST /memories` | `{scope, scope_key?, kind, content}` → `201` + the entry; `409 memory_full` when the scope is at its cap; a `scope_key` that names no scope of the host's is refused in the host's own code and words (§7.1). |
| `PUT /memories/{id}` | `{kind, content, disabled}` → the entry. |
| `DELETE /memories/{id}` | `204`. (The assistant's own `forget_memory` tool only disables.) |

`MemoryEntry` = `{id, scope: "global" | "scoped", scope_key, kind: "fact" | "preference" |
"lesson", content, source_session, disabled, created_at, updated_at}`. `global` entries are
read by every conversation; `scoped` ones by those of one `scope_key`, which the host names (a
workspace, a tenant, a project).

## 8. Limits

The runtime's `Limits` (host-configurable), served by `GET /status`:

| limit | default |
| --- | --- |
| characters in a message | 32 000 |
| image attachments per message | 8 |
| bytes of one decoded image | 4 MiB |
| bytes of one interaction answer | 6 000 |
| sessions per list page | 200 |

A client holds what its user writes to these before it sends it: the refusal of one that does not is
`invalid_request`, whose message is for whoever debugs the client. It reads `GET /status` first, and
takes an image's type from its bytes, since the server does.

`POST /chat` accepts a body up to what those limits admit (every attachment at its ceiling,
base64-encoded); every other route accepts 64 KiB.

## 9. Evolution, and what is deliberately absent

- **Versioning.** Additive changes (a new frame kind, a new optional field, a new code) keep the
  version: clients skip what they do not know. A change that alters or removes a shape bumps it
  (v3: `GET /status` lists the models users choose among instead of one model; v4: a call whose end
  was never observed is `output_unknown`, where `interrupted` meant that and a call that never ran
  alike, and a denial may carry the user's words; v5: outputs and errors are JSON values, a card is
  one `Interaction` with its answer wherever it is spoken of, questions and options have ids, a call
  that never ran is `not_executed`, a session may have no title, every code is a closed set, a
  provider is named by an id apart from its kind, and the memory every conversation reads is
  `global`).
- **Client-executed tools**: never. Tools run server-side under the record-before-execute
  invariant.
- **Client-owned history**: never (§2).
- **Resumable streams**: none. A turn belongs to its stream: when the client goes away the
  server stops the turn at its next step and records it cut short (`client_gone`). A client whose
  stream broke reads that record — or, while the server is still finishing, watches the session
  until the turn ends (as it does for a session opened while another tab's turn runs).
