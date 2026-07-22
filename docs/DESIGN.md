# drawboy — Design record

**Status: implemented (2026-07).** drawboy is an embeddable AI-assistant framework extracted from
the Heddle integration platform's production assistant: the same turn loop, durability
invariants, interaction machinery, context management, and UI — with every Heddle-specific
assumption surgically removed and replaced by a host seam. This record is the *why*: the
architecture, the port contracts, and the naming ledger. The wire contract lives in
[PROTOCOL.md](PROTOCOL.md); it wins on wire questions.

- [1. Vision](#1-vision)
- [2. Artifacts](#2-artifacts)
- [3. Architecture](#3-architecture)
- [4. Port contracts (drawboy-axum)](#4-port-contracts-drawboy-axum)
- [5. The host seam](#5-the-host-seam)
- [6. Invariants carried over from heddle (do not weaken)](#6-invariants-carried-over-from-heddle-do-not-weaken)
- [7. Frontend stack constitution](#7-frontend-stack-constitution)
- [8. Naming ledger](#8-naming-ledger)
- [9. Decision log](#9-decision-log)
- [10. Non-goals](#10-non-goals)
- [11. Known gaps / next steps](#11-known-gaps--next-steps)

## 1. Vision

> **The host owns the domain; drawboy owns the conversation.**

A host supplies tools, a system prompt, storage adapters, and a place to mount a router and a
React panel. drawboy supplies everything between "a user message arrived" and "the transcript is
durable and rendered": the multi-provider agent loop (rig 0.38), the record-before-execute audit
invariant, fenced turn leases, approval/question interaction cards, history assembly with
compaction, durable cross-session memory, the model-intelligence stack, the SSE protocol, and a
Mantine UI that renders it all.

Provenance: `heddle/crates/assistant` (core, ported), `heddle/apps/heddle/src/api/assistant.rs`
(host pipeline, generalized into a library), `heddle/console/app/src/assistant/` (UI,
generalized). The heddle test harness (scripted in-process OpenAI-compatible mock provider) is
ported wholesale and doubles as the example host's offline dev provider.

## 2. Artifacts

| artifact | what it is |
| --- | --- |
| `drawboy` (crate) | The orchestration core: `run_turn`, `Tool`/`ToolSet`, deferred tool groups, `InteractionBroker` + `RequiresApproval`/`AskQuestion`, history/compaction/memory, the model-intelligence stack, the `Frame` enum. Zero axum, zero database. |
| `drawboy-axum` (crate) | The host kit: storage **port traits** (it owns them), the full turn lifecycle (lease / heartbeat / checkpoint / fold / commit / background retry), and generic axum routers for chat, sessions, interactions, provider config, and memory. |
| `drawboy-postgres` (crate) | sqlx 0.8 implementations of every port, idempotent DDL bootstrap, and the `PgListener`-based cross-replica interaction relay. |
| `@coldsmirk/drawboy-core` (npm) | Framework-free protocol types, SSE parser, the `UiMessage` reducer (block ids, tool state machine), and `createAssistantClient(adapters)` — a hand-rolled subscription store with heddle's full send-outcome reconciliation. |
| `@coldsmirk/drawboy-react` (npm) | Mantine 9 compound components + the formed `<AssistantPanel>`/`<AssistantDrawer>`, plain CSS on `--drawboy-*` custom properties, English defaults + zh-CN locale pack. |
| `examples/minimal-host` | A tiny axum host (in-memory notes domain, three demo tools) + a Vite React app, running fully offline against the scripted mock provider. |

## 3. Architecture

```
                 ┌────────────────────────── host process ──────────────────────────┐
                 │  host tools ─┐                                                   │
  browser        │              ▼                                                   │
┌───────────┐    │   drawboy-axum ─────► drawboy (core) ────► rig ────► LLM API     │
│ react pkg │◄───┼── SSE frames │  ▲          │ frames                              │
│ core pkg  │────┼── REST ──────┘  │          ▼                                     │
└───────────┘    │                 │   InteractionBroker ◄─── answers (any replica) │
                 │            port traits            ▲                              │
                 │                 │                 │ NOTIFY                       │
                 │           drawboy-postgres ───────┘                              │
                 └───────────────────│──────────────────────────────────────────────┘
                                     ▼
                                  Postgres
```

- The **core** stays exactly as decoupled as heddle's crate: system prompt is a `&str` param,
  persistence is the `TurnCheckpoint` callback, lease fencing is the `LeaseProbe` closure, tools
  come in via `ToolSet`, events go out over an mpsc sender of `Frame`s. rig types are re-exported
  (`Message`, `OneOrMany`, content types) so hosts never import rig.
- The **kit** is heddle's HTTP pipeline with the store calls replaced by port-trait calls and the
  heddle-specific hooks (toolset assembly, prompt, context document, memory scoping) replaced by
  the `Host` trait. The turn task, lease heartbeat (`AbortOnDrop`), `with_lease_retry`,
  `spawn_commit_retry`, fold orchestration, and send-identity reconciliation port line for line.
- The **frames** the core emits are protocol frames (serialize 1:1 onto SSE). The core emits
  content frames (blocks, tools, interactions, usage, steps); the kit emits lifecycle frames
  (`turn_start`, compaction pair, `error`/`abort`, `finish`).

## 4. Port contracts (drawboy-axum)

`drawboy-axum` owns the port traits; `drawboy-postgres` is one implementation. All ports are
object-safe (`Arc<dyn …>`) — see the decision log for why dyn beats generics here.

```rust
/// One session row. `history` is the append-only transcript (rig message JSON, opaque here).
/// Resource ids are opaque strings (PROTOCOL.md §2 id conventions); the fencing `turn_token`
/// stays a Uuid — an internal credential, never on the wire.
pub struct SessionRecord {
    pub id: String,
    pub title: String,
    pub history: Value,
    pub turn_token: Option<Uuid>,
    pub locked_until: Option<DateTime<Utc>>,
    pub turn_message_id: Option<String>,
    pub last_message_id: Option<String>,
    pub context_tokens: Option<i64>,
    pub summary: Option<String>,
    pub summary_upto: i64,
    pub active_tool_groups: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    /// Create a fresh session already holding its turn lease (claim-at-birth closes the
    /// create/claim race). `id` and `token` are caller-minted so the create is replayable.
    async fn create(&self, id: &str, token: Uuid, title: &str, lease: Duration,
                    message_id: &str) -> Result<SessionRecord, StoreError>;
    /// Atomic claim: succeeds when the lease is free/expired or `token` already owns it
    /// (replayable). The returned row IS the history read — one statement, no follow-up.
    async fn claim(&self, id: &str, token: Uuid, lease: Duration,
                   message_id: Option<&str>) -> Result<Option<SessionRecord>, StoreError>;
    /// Token-fenced lease extension — the heartbeat tick and the approval-time probe.
    /// `false` = the token no longer names the running turn.
    async fn renew(&self, id: &str, token: Uuid, lease: Duration) -> Result<bool, StoreError>;
    /// Token-fenced mid-turn transcript write WITHOUT releasing the lease (the per-round /
    /// intent checkpoints). Folds `turn_message_id` into `last_message_id`.
    async fn checkpoint(&self, id: &str, history: Value, token: Uuid) -> Result<bool, StoreError>;
    /// Token-fenced commit-and-release: transcript + gauge + watermark + sticky groups + lease
    /// release in ONE write. `false` = superseded (the successor owns the conversation).
    async fn complete(&self, id: &str, turn: CompletedTurn) -> Result<bool, StoreError>;
    async fn get(&self, id: &str) -> Result<Option<SessionRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<SessionSummary>, StoreError>;
    /// Title + memo substring search (the episodic-recall seam for a host `search_sessions` tool).
    async fn search(&self, query: &str, limit: u64) -> Result<Vec<SessionSearchHit>, StoreError>;
    /// Lease-fenced delete: refused (`Locked`) while a turn runs.
    async fn delete(&self, id: &str) -> Result<DeleteOutcome, StoreError>;
}

#[async_trait]
pub trait ProviderStore: Send + Sync {
    /// The enabled toggle + active-provider pointer. `None` = never saved (env bootstrap applies).
    async fn state(&self) -> Result<Option<AssistantState>, StoreError>;
    async fn set_enabled(&self, enabled: bool) -> Result<(), StoreError>;
    async fn set_active(&self, provider: Option<&str>) -> Result<(), StoreError>;
    async fn list(&self) -> Result<Vec<ProviderRecord>, StoreError>;
    async fn get(&self, provider: &str) -> Result<Option<ProviderRecord>, StoreError>;
    /// Upsert honoring the tri-state key (None = keep stored, "" = clear, set otherwise).
    async fn put(&self, provider: &str, update: ProviderUpdate) -> Result<ProviderRecord, StoreError>;
    async fn delete(&self, provider: &str) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait MemoryStore: Send + Sync {
    /// The memory policy (`MemorySettings`); `None` = never saved (defaults apply).
    async fn policy(&self) -> Result<Option<MemorySettings>, StoreError>;
    async fn put_policy(&self, policy: &MemorySettings) -> Result<(), StoreError>;
    /// Enabled platform entries + the given scope's enabled entries, newest first.
    async fn for_turn(&self, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError>;
    async fn list(&self, scope: Option<&str>, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError>;
    async fn get(&self, id: &str) -> Result<Option<MemoryRecord>, StoreError>;
    /// Count-then-insert under a per-bucket serialization (advisory lock in Postgres): two
    /// concurrent inserts must not both pass the cap.
    async fn insert(&self, entry: NewMemory, cap: u64) -> Result<InsertOutcome, StoreError>;
    async fn update(&self, id: &str, kind: &str, content: &str, disabled: bool)
                    -> Result<Option<MemoryRecord>, StoreError>;
    async fn delete(&self, id: &str) -> Result<bool, StoreError>;
}

/// Cross-replica interaction-answer delivery. `NullRelay` (the default) is correct for a
/// single-replica host: an answer that resolves nothing locally is stale by definition.
#[async_trait]
pub trait InteractionRelay: Send + Sync {
    /// Forward an answer no local park claimed toward whichever replica holds the interaction.
    async fn broadcast(&self, id: &str, response: &Value) -> Result<(), StoreError>;
}
```

`StoreError` is a single opaque-message error type (`StoreError(String)` + `retryable` marker is
deliberately absent — the kit's retry policy treats every store error as transient within its
bounded windows, exactly like heddle).

## 5. The host seam

```rust
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// The system prompt. MUST be byte-stable across requests (provider prompt caches key on
    /// it) and, when tool grouping is used, must name the group ids and `load_tool_group`.
    fn system_prompt(&self) -> &str;
    /// Assemble this turn's toolset. The host decides approval gating by wrapping mutating
    /// tools via `turn.require_approval(...)`; `turn.ask_question_tool()` adds elicitation.
    fn toolset(&self, turn: &TurnHandle) -> ToolSet;
    /// Render the per-turn context document from the request's opaque `context` value (sent
    /// alongside the prompt, never persisted). Return `None` for nothing.
    fn context_document(&self, context: Option<&Value>) -> Option<String>;
    /// Which memory scope this turn resolves against (e.g. heddle: the active application key).
    fn memory_scope_key(&self, context: Option<&Value>) -> Option<String> { let _ = context; None }
    /// Validate a scope key on memory writes (e.g. "names a real application"). Default accepts.
    async fn validate_scope_key(&self, scope_key: &str) -> Result<(), String> { let _ = scope_key; Ok(()) }
    /// Summarizer directives (English generic default; heddle overrides to zh-CN + domain).
    fn summary_directives(&self) -> SummaryDirectives { SummaryDirectives::default() }
    /// User-facing strings (English defaults; heddle passes zh-CN). The persisted markers in
    /// here must stay stable per deployment — see `Lexicon`.
    fn lexicon(&self) -> Lexicon { Lexicon::default() }
}
```

`TurnHandle` carries what per-turn tool construction needs: the session id, the frame sender,
the `InteractionContext` (broker + pauses + executing-call cursor), the fenced `LeaseProbe`, and
the turn's memory wiring behind `turn.remember_tool()` / `turn.forget_memory_tool()` — the
built-in durable-memory tools the host grants explicitly (never auto-registered: whether the
model may write memory is a host product decision, and gating them behind
`turn.require_approval(...)` stays composable per tool).
Assembly: `Assistant::builder(host).sessions(…).providers(…).memories(…).relay(…).limits(…)
.env_bootstrap(…).build()` → `assistant.router()` (a plain `axum::Router`) — auth stays host
middleware.

## 6. Invariants carried over from heddle (do not weaken)

1. **Record-before-execute.** Before a mutating tool runs, its pending call is durably
   checkpointed with a result-unknown placeholder; a checkpoint that cannot land aborts the turn
   before the side effect. After every completed round the real result overwrites it.
2. **Abort-commit.** Every turn exit appends `user message + completed rounds + streamed text
   (interruption-marked)`; an executed side effect never vanishes from the transcript. A call
   whose execution provably never began is dropped; one whose executing poll was cancelled
   commits closed under the result-unknown placeholder.
3. **Fenced leases.** One turn per session across replicas: caller-minted stable owner token,
   heartbeat renewal at lease/3 under `AbortOnDrop`, claim-is-read (`RETURNING *`), single-exit
   fenced complete (persist + release atomically, before the terminal frame), bounded
   `with_lease_retry` + background `spawn_commit_retry` up to the lease horizon.
4. **Approval re-arms the lease.** An approval arriving after lease lapse must not execute under
   a successor's claim — the probe is a fenced renewal, not a read.
5. **Append-only transcript, assembled context.** The stored history never shrinks; the model
   reads `assemble_context` (memo + reasoning-stripped, image-pruned, stale-result-elided tail).
   Compaction moves a watermark; truncate-fallback measures against the pruned view.
6. **Errors are values.** A tool failure is `{"error": …}` judged by top-level key, never a
   substring scan; a denied approval is final.
7. **Interaction parks are unbounded but accounted.** Human decisions have no deadline; parked
   time is uncharged against the tool-runtime budget via `InteractionPauses`; parks self-cancel
   on disconnect and deregister via the `Deregister` drop guard.

## 7. Frontend stack constitution

**Owner-mandated: the frontend engineering stack is IDENTICAL to the sibling library repos**
(`inkstone`, `abacus`, `nodeloom`, `canon`) — not similar, identical. Where siblings differ among
themselves, inkstone (the newest library scaffolding) wins; deviations are logged here.

| concern | choice | source |
| --- | --- | --- |
| package manager | `pnpm@11.10.0` (`packageManager` field) | inkstone |
| Node engines | `>=24` | all siblings |
| TypeScript | `^6.0.3` | inkstone/nodeloom |
| React | dev `^19.2.7`, peer `>=19` | inkstone/abacus-mantine |
| Mantine | dev `^9.4.1`, peer `^9.0.0` | nodeloom-mantine/abacus-mantine |
| build | tsdown `^0.22.2` + root `tsdown.base.ts` (ESM-only, dts, fixedExtension false, comments stripped) | inkstone |
| tests | vitest `^4.1.8`, root `vitest.config.ts` with source aliases, jsdom, globals, `vitest.setup.ts` stubs | inkstone |
| eslint | `@coldsmirk/eslint-config` `^0.7.0`, `defineEslintConfig({ react: true, type: "lib" })`, no overrides | inkstone |
| tsconfig | `@coldsmirk/tsconfig` `^0.7.0` — `tsconfig.base.json` extends `/react` with `customConditions: ["source"]`, `types: []` | nodeloom (inkstone predates canon's tsconfig package; the owner's constraint names it explicitly) |
| stylelint | `@coldsmirk/stylelint-config` `^0.7.0` + `lint:css` scripts (drawboy-react ships CSS) | nodeloom (the CSS-shipping sibling) |
| commitlint | `@coldsmirk/commitlint-config` `^0.7.0` via `defineCommitlintConfig()` | all |
| husky | `commit-msg` → commitlint, `pre-commit` → lint-staged, `pre-push` → `pnpm typecheck && pnpm test` | inkstone/nodeloom |
| release | `cliff.toml` + `RELEASING.md` + `scripts/version.ts` (jiti) + `version:{patch,minor,major}` scripts | inkstone |
| package.json shape | `exports` with `source` condition, ESM-only `types`/`default` (no CJS twin), `files: ["dist"]`, `publishConfig` stripping `source`; styles shipped as `"./styles.css": { source, default }` with `sideEffects: ["*.css"]` | inkstone (ESM-only) + nodeloom-mantine (styles.css) |
| example app | Vite `8.0.16` + `@vitejs/plugin-react` `6.0.2` | heddle console — the owner's only Vite app; no sibling library ships a Vite playground, so the owner's product repo is the closest precedent |

## 8. Naming ledger

Every significant public name, with rejected alternatives and rationale. Rule of thumb applied
throughout: **keep the heddle name where the general concept is unchanged** (renaming proven
vocabulary is churn), **rename where the heddle name encoded heddle** (the extraction is exactly
the removal of those assumptions).

| name | rejected | rationale |
| --- | --- | --- |
| **drawboy** | — | The weaver's assistant: the boy who sat atop the draw loom and pulled the cords the weaver called for. Heddle is the loom; drawboy is its assistant — extracted, it remains "the assistant that works any loom". Joins the owner's craft-object family (abacus, inkstone, ledger, heddle). |
| `Frame` (core event enum) | `AssistantEvent` (heddle), `StreamEvent`, `TurnEvent` | PROTOCOL.md is the contract and calls them frames; the enum is that contract's Rust form and serializes 1:1 onto the wire. "Event" invited a second, internal vocabulary next to the wire's. |
| `turn_start` frame | `session` (heddle) | The frame opens a *turn* and carries two identities (session + message). Naming it after one payload field understated it; heddle's `session` also collided with the session REST resource. |
| `finish` frame | `done` (heddle) | AI SDK alignment where semantics are identical — gratuitous divergence from the ecosystem's word for the same thing helps nobody. |
| `abort` vs `error` frames | one `error` for both (heddle) | A runtime-terminated turn (superseded/stalled/tool_timeout) is machine-classifiable and client-localizable; a provider failure is a display-ready message. Conflating them forced heddle to bake zh-CN into the core. |
| `tool_input_available` / `tool_output_*` | `tool_call` / `tool_result` (heddle) | The AI SDK part-state names, adopted because the protocol adopts its state machine; `input-streaming` slots in later without renaming anything. |
| `output_denied` state | folding denial into `output_error` (heddle) | A denial is the *user's* verdict, not a tool failure; the UI renders it distinctly and the model is told it is final. Worth a state. |
| `interaction_request` frame | AI SDK's tool-part approval states alone | Kept from heddle: `ask_question` elicitation has no tool-state equivalent, and both card kinds share the REST answer path + relay semantics. |
| `interaction_resolved` frame | none (heddle) | Multi-view/tab clients need the card cleared when *any* replica resolves it; heddle inferred it from the following tool_result, which arrives only after the tool finishes executing. |
| `data` frame with `data_type` | AI SDK's `data-*` type pattern | A closed `type` vocabulary keeps both sides a plain tagged union (serde / TS discriminated union); extensibility confined to one declared field instead of a pattern over the tag. |
| `UiMessage` / `parts` | `DisplayMessage`/`segments` (heddle), `ChatMessage` | "One shape, two sources" is the design; `UiMessage` names the shape after its consumer, and `parts` follows the AI SDK anatomy the React components mirror. |
| `step_start` part/frames | `round` | rig and the AI SDK both say "step"; heddle's docs said "round" informally but never on the wire. |
| `MemoryScope::Scoped` + `scope_key` | `App`/`app_key` (heddle), `workspace`, `namespace`, `Global`/`Local` | The host's business-scope concept must stay abstract; `workspace`/`namespace` presume a domain shape. `Platform` (deployment-wide) survives from heddle — it is host-neutral; `Scoped` + `scope_key` says exactly "bounded by the host's key" with no further claim. Wire values `"platform"` / `"scoped"`. |
| `Lexicon` | `Strings`, `Messages`, `Copy`, `I18n` | The deliberate word for "the fixed vocabulary a deployment speaks": `Strings` is what everything is, `Copy` collides with the Rust trait, `I18n` overpromises (it is one struct, not a framework). Fields that persist into transcripts are documented as deployment-stable. |
| `SummaryDirectives` | `SummaryPrompt`, `CompactionStyle` | It directs the summarizer (system prompt + language/section expectations) — more than a prompt string, less than a style system. |
| `Host` trait | `AssistantHost`, `Embedder`, `TurnHost` | Port traits in the kit are unprefixed (`SessionStore`, not `AssistantSessionStore`); the host trait follows. `drawboy_axum::Host` reads as the docs speak ("the host supplies…"). |
| `Assistant` (kit state) + `AssistantBuilder` | `Drawboy`, `AssistantKit`, `Engine` | The one embeddable object a host constructs and mounts; naming it after the crate would say nothing, `Engine` overclaims (rig is the engine). |
| `TurnHandle` | `TurnContext` (heddle name, removed) | heddle's `TurnContext` was the *editor context payload* — a different concept that no longer exists in core. `Handle` says "capabilities for wiring tools into this turn", not data. |
| `InteractionContext` | five positional ctor args (heddle) | `AskQuestion`/`RequiresApproval` share four turn-scoped collaborators (broker, frames, pauses, cursor); a named bundle keeps ctors honest and extension additive. |
| `ExecutionCursor` | `CurrentCall`, `CallTracker` | The queue of announced-not-settled call ids whose *front* is the executing call (rig executes sequentially in announcement order); "cursor" is precisely a position in a sequence. |
| `NullRelay` | `LocalRelay`, `SoloRelay`, `NoopRelay` | The null-object pattern by its standard name; "local" would wrongly suggest it delivers locally (local delivery happens *before* the relay is consulted). |
| `SessionStore::claim/renew/checkpoint/complete` | heddle's `claim_assistant_turn` etc. | The `assistant_` prefix and `_turn` suffix carried heddle's flat-store namespace; on a trait named `SessionStore` the verbs alone are exact. |
| `MemoryStore::policy` | `settings`, `config` | `MemorySettings` (the struct, kept from heddle) is *stored policy*; `policy()` reads better than `settings()` returning `MemorySettings` twice over. A standalone `SettingsStore` port was rejected — see decision log. |
| `drawboy_postgres::bootstrap_schema` | `migrate`, `ensure_schema` | It is idempotent DDL, deliberately not a migration tool (heddle's stance); "bootstrap" says run-at-boot, "schema" says what it touches. |
| `createAssistantClient` / `AssistantClient` | `createDrawboy`, `createChatStore` | Brief-fixed factory name; the returned object is a client of the protocol, not a UI store — cache/notify/query concerns live behind its adapters. |
| `ClientAdapters`: `transport`, `sessionCache`, `notify`, `onUnauthorized`, `onToolResult` | `fetcher`, `queryClient`, `toaster` | Named by *role in the protocol*, not by the host library that usually fills it (`queryClient` would marry the API to TanStack). `onToolResult` replaces heddle's `WRITE_TOOL_STALE_ROOTS` table — the host maps tool names to its own invalidations. |
| `--drawboy-*` CSS custom properties | `--dwb-*` | Brief-fixed; matches nodeloom's `--nodeloom-*` full-name convention. |
| `<AssistantPanel>` / `<AssistantDrawer>` | `<Drawboy>`, `<ChatPanel>` | The formed compositions: panel = fills its container, drawer = the heddle-style overlay-free side drawer. Compound parts (`Conversation`, `Composer`, `ToolCard`, …) name capabilities, not the brand. |
| `locales` export (`locales.en`, `locales.zhCN`) | per-component label props only | One override point, Mantine-style naming (`zhCN` matches dayjs/Mantine locale ids); components still accept granular label overrides through context. |
| table names `drawboy_sessions` / `drawboy_providers` / `drawboy_settings` / `drawboy_memories` | heddle's `assistant_*` | The library must not squat generic names in a host's schema; the `drawboy_` prefix is the namespace. NOTIFY channel `drawboy_interaction` for the same reason. |
| env prefix parameter (`AssistantConfig::from_env("DRAWBOY")`) | hardcoded `DRAWBOY_*`, kit-owned parsing | The struct owns its env convention (`{prefix}_PROVIDER`, `_API_KEY`, `_MODEL`, `_BASE_URL`, `_CONTEXT_WINDOW`, `_VISION`) but the *prefix* is host identity; heddle passes `HEDDLE_ASSISTANT`. |
| block ids `b1`, `b2`, … | UUIDs, `text-1`/`reasoning-1` | Monotonic per stream, opaque to clients, deterministic for golden fixtures. The kind is on the frame; encoding it in the id would duplicate contract. |

## 9. Decision log

**Opaque string ids over `Uuid` types.** Every resource id — session, message, interaction,
memory entry — is `String` in the Rust types, `TEXT` in Postgres, and "opaque string" on the
wire (PROTOCOL.md §2 id conventions), matching the tool-call and block ids that were always
strings. The server needs only equality, persistence, and echo from an id; parsing UUID
structure at the boundary was inherited shape, not a requirement — and it forced every client
into `crypto.randomUUID`, which is absent outside secure contexts. Whoever creates a resource
mints its id (the kit mints UUID-formatted strings; the shipped TS clients mint nanoid);
client-supplied ids are bounded at the boundary (non-empty, ≤ 128 chars, no control
characters). The fencing `turn_token` deliberately stays a `Uuid`: an internal credential that
never leaves the server gains nothing from format freedom. Rejected: keeping `Uuid` and
polyfilling the client (fixes one symptom, keeps the coupling); per-id-kind newtypes
(ceremony with no invariant to protect — the wire shape pins them all as strings anyway).

**dyn ports over generic routers.** The kit's state is `Arc<dyn SessionStore>` etc., not
`Router<S: SessionStore, P: …>`. One assistant instance exists per process; monomorphization buys
nothing, while five type parameters infect every handler signature and every host's type
annotations. Object safety costs only `async_trait`, already in the stack.

**`SettingsStore` folded away.** heddle stored the toggle/pointer and the memory policy in a
platform KV table. Ports describe *capabilities*, not tables: the toggle/pointer are provider
state (`ProviderStore::state/set_enabled/set_active`), the policy is memory state
(`MemoryStore::policy/put_policy`). drawboy-postgres still uses one `drawboy_settings` KV table
underneath — a storage choice invisible above the ports.

**Interaction→part binding via `ExecutionCursor`.** rig's `ToolDyn::call` receives only
arguments, so a parked tool cannot know its own call id; heddle's UI punted (one global card).
drawboy's protocol binds cards to tool parts: the stream loop records announced call ids in
order, rig executes sequentially inside the next poll, so the queue front is the executing call.
`interaction_request.tool_call_id` is `Option` — `None` degrades to the reducer's
oldest-non-terminal-by-name rule.

**Steps derived in the loop.** rig marks no round boundaries; the loop emits `step_start` at the
first assistant content of a round and `step_end` when the round's last pending call settles (or
at stream end). Purely observational — no behavior hangs off steps; they exist for rendering
(round separators) and AI SDK shape parity.

**Errors keep thiserror English; the wire localizes.** heddle baked zh-CN into
`AssistantError`'s `#[error]` strings. drawboy's core errors are English (they are also log
lines); the kit renders user-facing frames through `Lexicon` — machine-classifiable aborts as
`abort {reason}`, display-ready messages as `error {message}`.

**The mock provider ships as a library.** heddle's `agent_loop.rs` scripted OpenAI-compatible
mock was test-only; drawboy exposes it as `drawboy::mock` behind the `mock-provider` feature —
the same harness is the core's e2e suite AND the example host's offline dev provider (a dev
provider you can script beats a canned-response fork of it).

**Session detail derives from the transcript on read.** `GET /sessions/{id}` recomputes
`UiMessage[]` from the stored history every read (heddle's approach). Rejected caching the
derived view: the transcript is the single source of truth, and derivation is O(history) with
tiny constants.

**pnpm catalog not used.** Siblings pin dependency versions per-package without a
`pnpm-workspace.yaml` catalog; drawboy matches (stack-identity constraint) even though a catalog
would deduplicate three Mantine pins.

**Rust side mirrors heddle, not the frontend constitution.** Cargo workspace resolver 3, edition
2024, `rust-toolchain.toml` pinned 1.96.0, workspace.dependencies with member opt-in — lifted
from heddle verbatim (the owner's only Rust precedent). rig `0.38` from crates.io; sqlx `0.8`
(not sea-orm — brief-mandated: the library must not impose an ORM on hosts).

**License MIT** (brief-mandated for the open-source extraction; siblings vary — nodeloom
Apache-2.0, inkstone UNLICENSED — so there is no single sibling convention to inherit).

**`playground/` is a new convention, not inherited.** No sibling repo has one (their workspaces
stop at `packages/*`), so this establishes the pattern for the portfolio: a third top-level area
beside `crates/` and `examples/` holding the development harness (`playground/host` +
`playground/app`, both unpublished). The split with `examples/minimal-host` is deliberate — the
example is documentation (the README's embedding story, kept minimal), while the playground is
the verification bench: a host-served scenario library over the mock director that exercises
every protocol state (reasoning interleave, multi-step tools, approve/deny/fail, abort,
`ask_question` variants, `data` frames, compaction, usage), plus env-selected real-provider and
Postgres modes. Kept out of `examples/` so the example never grows harness features; scenario
selection rides `context.scenario` → a marker line in the context document, so the director
stays stateless and a real provider treats it as inert data.

## 10. Non-goals

- No provider adapter layer (rig IS that layer); no browser-direct provider calls.
- No client-owned history; no client-executed tools.
- No shadcn/registry distribution; no publishing to registries from this build.
- No admin panels in `@coldsmirk/drawboy-react` v1 (provider settings / memory settings are host
  concerns; `ModelSwitcher` IS included because it is a chat-surface affordance).
- heddle itself is untouched; its migration onto drawboy is a later phase.

## 11. Known gaps / next steps

- **heddle migration**: replace `crates/assistant` + `api/assistant.rs` + console assistant with
  drawboy artifacts; heddle supplies zh-CN `Lexicon`, its prompt, its toolset, sea-orm adapters
  (or adopts drawboy-postgres tables).
- **ts-rs codegen**: protocol types are hand-written and fixture-verified; generating the TS
  types from the Rust `Frame`/`UiMessage` enums is a clean later step.
- **Tool input streaming**: reserved frames (`tool_input_start`/`tool_input_delta`) await rig
  exposing argument deltas.
- **Devtools**: a frame-log inspector panel (the fixtures give it a replay format for free).
- **Postgres relay listener backoff tests** run only under `DRAWBOY_TEST_DATABASE_URL`; a
  containerized CI lane would exercise them by default.
- **rig's in-stream invalid-tool-call retry ghosts the live view**: when the model streams a
  tool call rig cannot resolve, rig silently injects corrective feedback and re-completes
  within the same round — the aborted attempt's text stays painted in the live transcript,
  while the committed history keeps only the corrected attempt (reopening the session heals
  the view). A block-revoke frame awaits rig exposing the retry boundary to its stream
  consumer.
