# drawboy — Design record

**Status: implemented (2026-12, protocol v5).** drawboy is an embeddable AI-assistant framework: a
turn engine with its own tool loop and transcript, a runtime that keeps a conversation whole across
replicas and crashes, and a UI that draws it — with everything of the domain left to a host seam.
This record is the *why*: the architecture, the port contracts, the invariants, and the
naming ledger. The wire contract lives in [PROTOCOL.md](PROTOCOL.md); it wins on wire questions.

- [1. Vision](#1-vision)
- [2. Artifacts](#2-artifacts)
- [3. Architecture](#3-architecture)
- [4. Port contracts (drawboy-host)](#4-port-contracts-drawboy-host)
- [5. The host seam](#5-the-host-seam)
- [6. Invariants (do not weaken)](#6-invariants-do-not-weaken)
- [7. Frontend stack constitution](#7-frontend-stack-constitution)
- [8. Naming ledger](#8-naming-ledger)
- [9. Decision log](#9-decision-log)
- [10. Non-goals](#10-non-goals)
- [11. Known gaps / next steps](#11-known-gaps--next-steps)

## 1. Vision

> **The host owns the domain; drawboy owns the conversation.**

A host supplies tools, a system prompt, storage adapters, an authenticated principal, and a place
to mount two routers and a React panel. drawboy supplies everything between "a user message
arrived" and "the transcript is durable and rendered": the multi-provider tool loop, the
record-before-execute audit invariant, fenced turn leases, approval/question cards, context
assembly with compaction, durable cross-session memory, the model-knowledge stack, the SSE
protocol, and a Mantine UI that renders it all.

rig-core is the **provider transport** — one streaming completion per round — and nothing more:
no rig type crosses the core's public API, and none is ever persisted.

The test harness (a scripted, in-process OpenAI-compatible mock provider) doubles as the example
host's offline model and the playground's scenario director.

## 2. Artifacts

| artifact | what it is |
| --- | --- |
| `drawboy` (crate) | The core: the turn engine (`run_turn`) that drives the tool loop round by round, the `Tool` / `ToolSet` API, interactions (`InteractionBroker`, `AskQuestion`), the versioned transcript (`Entry`) and provider-aware replay, compaction (fold records + executed-actions ledger), memory, the model-knowledge stack (catalog, `ModelFacts` probes, `resolve_model`), `Frame` / `UiMessage`. No web framework, no database. |
| `drawboy-host` (crate) | The framework-agnostic runtime: the storage **ports** (it owns them), the `Host` seam, `Models`, `Principal`, and the `Assistant` — the turn lifecycle (claim, heartbeat, checkpoint, commit, replay, cancel, shutdown, panic recovery), sessions, `ProviderService`, `MemoryService`, the relay. Feature `in-memory` ships single-process stores; feature `conformance` ships the port conformance suite. |
| `drawboy-axum` (crate) | The HTTP adapter only: `chat_router` and `admin_router`, the `Caller` extractor, the typed DTOs, and the one error shape. |
| `drawboy-postgres` (crate) | sqlx implementations of every port, a versioned migration runner, and the LISTEN/NOTIFY relay. Depends on `drawboy-host`, not on axum. |
| `@coldsmirk/drawboy-core` (npm) | Framework-free protocol types, the SSE parser, the `UiMessage` reducer, `createAssistantClient` (one view as a subscription store: its turn, its draft, its queue, the card that waits, and the reconciliation of a send whose stream broke), and `createAdminClient`. |
| `@coldsmirk/drawboy-react` (npm) | The main entry needs no component library: the provider and hooks, the faces of tools and their resolution, the transcript's blocks, the waiting card, and the words for each code, in English and zh-CN. `/fences` reads what the model wrote for the host off a reply. `/mantine` is the kit: Mantine 9 compound components + the formed `<AssistantPanel>` / `<AssistantDrawer>`, plain CSS on `--drawboy-*` custom properties. |
| `examples/minimal-host` | A tiny axum host (in-memory notes domain, three demo tools) + a Vite app, fully offline against the mock provider. |
| `playground/` | The verification bench: a host-served scenario library covering every protocol state, plus real-provider and Postgres modes. |

## 3. Architecture

```
                 ┌──────────────────────────────── host process ───────────────────────────────┐
                 │  host middleware ──► Principal        host tools ─┐                         │
  browser        │        │                                          ▼                         │
┌───────────┐    │   drawboy-axum ──► drawboy-host (Assistant) ──► drawboy (engine) ──► rig ──►│ LLM API
│ react pkg │◄───┼── SSE frames            │   ▲        │               │ frames              │
│ core pkg  │────┼── REST (chat / admin)   │   │        ▼               ▼                     │
└───────────┘    │                         │   │   InteractionBroker ◄─ answers (any replica) │
                 │                     port traits      ▲                                     │
                 │                         │            │ NOTIFY (answers, cancels)           │
                 │                   drawboy-postgres ──┘                                     │
                 └─────────────────────────│──────────────────────────────────────────────────┘
                                           ▼
                                        Postgres
```

- **The engine** (`drawboy::run_turn`) owns the loop: per round it assembles the context (fold
  memo + tail, replayed for the target provider), streams one completion through the
  `Transport`, shapes the stream into frames (exact steps, block ids, tool-input deltas, inline
  `<think>` splitting per model profile), and runs the round's calls in order — prepare the input →
  repair and validate it by the schema → let the tool check it → ask the turn's approval policy, and
  park where it asks → checkpoint the intent (mutating tools) → execute under a budget that excludes
  this call's park → record the capped result → checkpoint. Every checkpoint is a whole transcript: the round's calls not run yet carry a
  not-executed placeholder until a later checkpoint replaces it. Retries happen only before a
  round produced output; a context overflow folds and retries once. Folds are sized from the
  model's window (the recent context kept, the memo, and the summarizer's own request), so a small
  window folds as surely as a large one. Cancellation is a token (the user, a successor, the
  client leaving — a reader that stopped reading counts, for good — the server shutting down).
- **The transcript** is drawboy's own, versioned per entry (`ENTRY_FORMAT`): a user entry, one
  assistant entry per round (content in stream order, its end — stop, length, content filter, or
  an interruption with its cause), and one tool-result entry per call (outcome, output, the
  cards it showed with their answers, what its view is given, data parts). Folds are append-only records (`FOLD_FORMAT`) with their seam position and watermark;
  the history itself never shrinks.
- **The runtime** (`drawboy_host::Assistant`) owns everything around a turn: validation, the
  claim, the heartbeat, the host's word on the turn (`Host::prepare`), the journal the engine checkpoints through, the commit before the terminal
  frame, background commit replay, the relay, provider and memory services — independent of any
  web framework. The HTTP adapter is a thin mapping.
- **Frames**: the engine emits content frames and a failed turn's `error` / `abort`; the runtime
  emits `turn_start`, the commit's verdict, and `finish`.

## 4. Port contracts (drawboy-host)

`drawboy-host` owns the ports; `drawboy-postgres` and the `in-memory` feature implement them, and
`drawboy_host::conformance` is the suite every implementation must pass (run by both). All ports
are object-safe (`Arc<dyn …>`).

```rust
/// Transient (retry within a bounded window) vs permanent (refuse now) — the runtime retries only
/// the former; Postgres maps SQLSTATE classes (connection, resources, serialization, lock
/// timeout) to Transient.
pub enum StoreError { Transient(String), Permanent(String) }

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn create(&self, session: &NewSession) -> Result<Option<SessionMeta>, StoreError>;
    async fn claim(&self, request: &ClaimRequest) -> Result<ClaimOutcome, StoreError>;
    async fn renew(&self, lease: &Lease, duration: Duration) -> Result<LeaseStatus, StoreError>;
    async fn checkpoint(&self, lease: &Lease, base: u32, entries: &[StoredEntry]) -> Result<LeaseStatus, StoreError>;
    /// The card the running turn waits on (`None`: none) — what every replica checks answers against.
    async fn park(&self, lease: &Lease, interaction: Option<&Interaction>) -> Result<LeaseStatus, StoreError>;
    async fn complete(&self, lease: &Lease, commit: &TurnCommit) -> Result<CompleteOutcome, StoreError>;
    async fn release(&self, lease: &Lease) -> Result<LeaseStatus, StoreError>;
    async fn request_cancel(&self, owner: &Principal, session_id: &str, message_id: &str) -> Result<CancelOutcome, StoreError>;
    async fn meta(&self, owner: &Principal, session_id: &str) -> Result<Option<SessionMeta>, StoreError>;
    async fn read(&self, owner: &Principal, session_id: &str, since: u32) -> Result<Option<SessionRead>, StoreError>;
    async fn list(&self, owner: &Principal, cursor: Option<&SessionCursor>, limit: u32) -> Result<Vec<SessionSummary>, StoreError>;
    async fn search(&self, owner: &Principal, query: &str, limit: u32) -> Result<Vec<SessionSearchHit>, StoreError>;
    async fn delete(&self, owner: &Principal, session_id: &str) -> Result<DeleteOutcome, StoreError>;
}
```

- **create** is claim-at-birth and replayable (same id + token → the same answer); `None` when the
  id is taken — by another create, or another owner (indistinguishable from missing, by design).
- **claim** is the read: the atomic claim returns everything the turn starts from (metadata, the
  current fold, the tail after its watermark). Granted when no live lease is held or the token
  already holds it; clears a stale cancel request.
- **renew** answers `Held`, `CancelRequested` (another replica asked it to stop), or `Lost`.
- **checkpoint** replaces the rows from the turn's `base` on — each checkpoint supersedes the
  turn's previous one — and a crashed turn's last checkpoint simply stands (every checkpoint is
  coherent: each call it records has a result).
- **park** records the whole card the running turn waits on, fenced like a checkpoint, before the
  card is announced; `SessionMeta::parked` reads it back while the turn runs, and a claim, a commit,
  or a release clears it. An answer is judged against it on whichever replica it lands: what an answer
  may say depends on what the card asks.
- **complete** is the single exit: entries, folds, occupancy (with its source), tool groups, and
  the lease release in one fenced write — `Committed`, `AlreadyCommitted` (a replay of a landed
  commit, recognized by the last committed token), or `Superseded`.
- **release** ends a lease with nothing written — and removes a session in which nothing was ever
  recorded, so a first message the host refuses leaves no empty conversation in the list.
- Reads, lists, search, cancel, and delete are **owner-scoped**: another principal's session does
  not exist.

```rust
#[async_trait]
pub trait ProviderStore: Send + Sync {
    async fn state(&self) -> Result<Option<AssistantState>, StoreError>;   // enabled + active
    async fn set_state(&self, state: &AssistantState) -> Result<(), StoreError>;
    async fn list(&self) -> Result<Vec<ProviderConfig>, StoreError>;
    async fn get(&self, id: &str) -> Result<Option<ProviderConfig>, StoreError>;
    /// `KeyUpdate::Keep { base_url }` keeps the key only while it is stored with that endpoint, and a
    /// stored provider's kind never changes (`PutOutcome::Moved` otherwise); the update's measured
    /// offered models take their facts.
    async fn put(&self, id: &str, update: &ProviderUpdate) -> Result<PutOutcome, StoreError>;
    /// Take the model the assistant was started with, only while no state is stored — atomically; a state stored
    /// meanwhile wins (`Adoption::Declined`) and nothing is written.
    async fn adopt(&self, id: &str, update: &ProviderUpdate, state: &AssistantState) -> Result<Adoption, StoreError>;
    /// Also clears the active pointer when it named the provider, and withdraws its offered models.
    async fn delete(&self, id: &str) -> Result<bool, StoreError>;
    async fn offered(&self) -> Result<Vec<OfferedModel>, StoreError>;          // in order
    /// Whole-list replace: every entry names a stored provider, each (provider, model) once;
    /// concurrent replacements serialize.
    async fn set_offered(&self, models: &[OfferedModel]) -> Result<(), StoreError>;
}

#[async_trait]
pub trait MemoryStore: Send + Sync {
    async fn policy(&self) -> Result<Option<MemorySettings>, StoreError>;
    async fn put_policy(&self, policy: &MemorySettings) -> Result<(), StoreError>;
    async fn for_turn(&self, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError>;
    async fn list(&self, scope: Option<MemoryScope>, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError>;
    async fn get(&self, id: &str) -> Result<Option<MemoryRecord>, StoreError>;
    /// Count-then-insert under per-bucket serialization: concurrent inserts never both pass the cap.
    async fn insert(&self, entry: &NewMemory, cap: u64) -> Result<InsertOutcome, StoreError>;
    async fn update(&self, id: &str, kind: MemoryKind, content: &str, disabled: bool) -> Result<Option<MemoryRecord>, StoreError>;
    async fn delete(&self, id: &str) -> Result<bool, StoreError>;
}

#[async_trait]
pub trait Relay: Send + Sync + 'static {
    /// Record an answer durably and notify the replicas.
    async fn publish_answer(&self, answer: &RelayedAnswer) -> Result<Published, StoreError>;
    /// Take recorded answers for locally parked cards (each is taken at most once).
    async fn take_answers(&self, interaction_ids: &[String]) -> Result<Vec<RelayedAnswer>, StoreError>;
    async fn publish_cancel(&self, session_id: &str, message_id: &str) -> Result<Published, StoreError>;
    /// Deliver the other replicas' signals; after every (re)connect call `RelaySink::resync`
    /// (the runtime also resyncs the parked cards every `renew_every`: signals are wakeups).
    fn listen(&self, sink: RelaySink);
}

#[async_trait]
pub trait UsageRecorder: Send + Sync {
    async fn record(&self, records: &[UsageRecord]) -> Result<(), StoreError>;
}
```

A `ProviderConfig` is what an operator set up, by an `id` of its own; its `kind` is what it speaks,
and several may be of one kind. It carries the operator's `label`, the key as entered — stored in plaintext, by decision (§9) — the model, the base URL,
and `ModelSettings` (the operator's window/vision/effort overrides plus the provider's measured
`ModelFacts`). An `OfferedModel` is a model users may choose beside the default: its provider, the
model id, the label users see, and the `ModelFacts` measured at the endpoint it records
(`measured_at`) — used only while its provider still runs there; a save that moves the provider
measures its offered models again. A stored key stays bound to its endpoint through concurrent
saves: a save keeps the key only by naming the endpoint it found it with, and the store compares
atomically. `LocalRelay` and `NoUsage` are the single-replica / no-accounting defaults.

## 5. The host seam

```rust
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// What this turn runs with, or why the host refuses it.
    async fn prepare(&self, turn: &TurnContext) -> Result<TurnSetup, HostRefusal>;
    /// Each frame the turn sends, from `turn_start` to `finish`, whether or not the client still
    /// reads — what a host's metrics of its turns and their tool calls are read from. Must not block.
    fn observe(&self, turn: &TurnContext, frame: &Frame) {}
}

TurnSetup::new(system_prompt).with_tools(set).with_context_document(text)
    .with_turn_policy(policy).with_summary_directives(directives)
```

**One hook decides a turn.** `prepare` is asked once the session is held and before anything is
recorded or sent, so it may wait: a quota, an entitlement, a closed conversation are read there with
`?`, from the host's own database. While it runs the lease is renewed, and a stop, a shutdown or a
client that leaves drops its future. A refusal is the host's own `HostRefusal` — `invalid`,
`forbidden`, `conflict`, `too_many_requests`, with the host's code and words —, and any error is one
too, told as `503 host_unavailable` and logged. A turn that ends there was never one: nothing is
recorded, and a session it would have begun does not exist. A compaction the user asks for sends the
conversation as a turn does, so it is asked of the host as well; a fold inside a turn is that turn's.
What the prompt, the tools, the limits and the language of a memo are may each differ by tenant and by
person; only the prompt's stability within a session is asked for, since providers cache the prefix.

`TurnContext` gives the **trusted** principal and host context, the session id, the **untrusted**
client context (whatever the client sent), the message that began the turn, and the memory tools bound
to it where the assistant keeps memory.

Tools implement `drawboy::Tool` — `name`, `description`, `input_schema`, `effect` (required: `ReadOnly`
or `Mutating`), an optional `prepare_input`, an optional `check_input` (a refusal over the input's
content, decided before any approval card is shown), and `call(input, &ToolContext) ->
Result<ToolOutput, ToolError>`: the value or the error the model reads, each with an optional `display`
its view is given instead, the images that stand beside a value, and an error that says whether the call
may have taken effect. They gather into a `ToolSet` (`tool`, deferred `group`s behind the stable
`load_tool_group` meta tool, `approval`, `max_tool_runtime`). A set never panics over a tool that cannot
serve: `check` names the first one, and a turn is refused a set that has one. `ToolContext` gives a call
its id, its data sink, its questions, and word that the turn must stop.

**Whether a call asks is one policy of the turn's set**, judged with the input the call would run
with; the default is by effect, so a host that lets a change run unasked says so.

**What a host writes, it can test by itself**, with no server and no model: a tool is called with a
`ToolContext::detached`, which has no turn behind it; `prepare` is asked with a `TurnContext` made by
hand — with `MemoryTools::detached` where the assistant keeps memory, since a set made without them
says nothing of the two — and its `TurnSetup` read; `ToolSet::iter` gives the tools of a turn, and `ToolSet::approval_for`
says whether a call asks — by the function the engine judges with, so a test holds what a turn does.

A turn runs in the tracing span `start_turn` was called in, as does every task it starts — its
lease's heartbeat, a commit replayed — so a host's request span holds what the turn, its tools
and its hooks trace.

Assembly — what a turn runs with is `prepare`'s; what the process stands on is the builder's:

```rust
let assistant = Assistant::builder(host, sessions, Models::managed(providers))   // or one ModelConfig
    .scoped_memory(memories, scopes)      // or .memory(memories), every entry of it global
    .relay(relay).usage(recorder).limits(limits).lease(lease)
    .build();
let app = Router::new()
    .nest("/assistant", drawboy_axum::chat_router(assistant.clone()).layer(user_auth))
    .nest("/assistant/admin", drawboy_axum::admin_router(assistant.clone()).layer(operator_auth));
// on shutdown — the running turns end (and commit) first, so their streams let the drain finish:
axum::serve(listener, app)
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        assistant.shutdown(Duration::from_secs(10)).await;
    })
    .await?;
```

What an assistant cannot do without, `builder` takes, so `build` has nothing left to fail at. What it
may go without — memory, an operator's providers — it says it has not (`memory()`, `providers()`
answer `None`), and the admin router mounts no route for it. `MemoryScopes` names the scopes a host
keeps memory by, and judges their names.

The host's user middleware puts a `Principal` on each chat request as an extension; a request
without one is refused (`401`) — a missing middleware fails closed. Where the middleware
establishes more of the request — the sign-in it rode, the language it is answered in — it puts a
`HostContext` beside the principal, which drawboy never reads itself: it hands it back to the
turn's hooks (`TurnContext::host_context`).

drawboy says no word to a user: a view is given codes, and says them in its reader's language. What
the server writes in English is for the model or for whoever reads a log. A host's refusal alone
carries words a view shows as they stand.

Whoever reads a conversation reads all of it: every tool's arguments and answers and the model's
reasoning reach their browser, whatever the page draws. So the person a turn acts for must be
trusted with everything its tools read.

## 6. Invariants (do not weaken)

1. **Record-before-execute.** Before a mutating tool runs, the turn durably checkpoints its intent
   (the call, with a result-unknown placeholder) through the `TurnJournal`; a checkpoint that
   cannot land stops the turn before the side effect (`abort: audit_unavailable`). A mutating call
   interrupted mid-run is recorded as possibly executed; a panicking tool is isolated (read-only →
   failed, mutating → unknown) and the turn continues.
2. **Abort-commit.** Every turn exit commits: the user message, every completed round, the
   partial round in flight (its cause recorded structurally), and a result for every call — so an
   executed side effect never vanishes from the transcript.
3. **Fenced leases.** One turn per session across replicas: a stable owner token minted per turn,
   a heartbeat renewing every `renew_every` (default 30 s of a 120 s lease) under `AbortOnDrop`
   (`Lost` → cancel as superseded; `CancelRequested` → cancel as cancelled), claim-is-read, a
   single fenced commit before the terminal frame, commit replay in the background up to the
   lease horizon, a `TaskTracker` that shutdown drains, and panic recovery that settles the lease
   from the last checkpoint.
4. **Approval re-arms the lease** before the approved tool runs — a fenced renewal, not a read —
   so an approval arriving after a lapse never executes under a successor. A denial is final and
   wire-distinct (`tool_output_denied`; the outcome is structural, never a substring scan), and is
   checkpointed, with the reason it carries, before anything follows it: a call asked again with a
   change is another call, on another card.
5. **Append-only transcript, assembled context.** Compaction appends a fold record and moves a
   watermark; it never rewrites history. The model reads the assembled view: the latest memo
   (with its deterministic ledger of executed actions) plus the tail, replayed for the target
   provider.
6. **One `UiMessage` shape, two sources — by construction.** Every fact the stream shows is a
   structured fact of the transcript (a round is a step, a tool part's state is its result's
   outcome, an interruption's cause is stored on its round, a fold's seam position is on its
   record). The engine's tests assert frames reduce to exactly the derived messages on every run;
   the recorded fixtures assert the TypeScript reducer agrees.
7. **Interaction parks are unbounded but accounted.** A human decision has no deadline; parked
   time is not charged to the tool's runtime budget; a park ends when the client leaves. A card
   is journaled whole before it is announced, so every replica gives an answer the same verdict, and a
   wrong answer leaves the card waiting.
8. **Nothing a host does makes drawboy panic.** A panic in a tool, in the approval policy, in `prepare`
   or in `observe` is contained where it happened: the call fails, the card is shown, the turn is
   refused, the frame goes on.

## 7. Frontend stack constitution

**Owner-mandated: the frontend engineering stack is IDENTICAL to the sibling library repos**
(`inkstone`, `abacus`, `nodeloom`, `canon`) — not similar, identical. Where siblings differ among
themselves, inkstone (the newest library scaffolding) wins; deviations are logged here.

| concern | choice | source |
| --- | --- | --- |
| package manager | `pnpm@11.10.0` (`packageManager` field) | inkstone |
| Node engines | `>=24` | all siblings |
| TypeScript | `^6.0.3` | inkstone/nodeloom |
| React | dev `^19.3.0`, peer `>=19` | inkstone/abacus-mantine |
| Mantine | dev `^9.7.2` (every `@mantine/*` package on one version — they peer on each other exactly), optional peer `^9.0.0`, for `drawboy-react/mantine` alone | inkstone (`^9.7.1`), moved together |
| opted-into renderers | `mermaid` `^12`, `remark-math` `^6`, `rehype-katex` `^7`, `katex` `^0.16`: optional peers, installed by a host that takes `/mantine/mermaid` or `/math` | — |
| build | tsdown `^0.23.1` + root `tsdown.base.ts` (ESM-only, dts, fixedExtension false, comments stripped) | inkstone |
| tests | vitest `^4.1.11`, root `vitest.config.ts` with source aliases, jsdom, globals, `vitest.setup.ts` stubs; components render under `MantineProvider env="test"` | inkstone |
| eslint | `@coldsmirk/eslint-config` `^0.8.2`, `defineEslintConfig({ react: true, type: "lib" })`, no overrides | inkstone |
| tsconfig | `@coldsmirk/tsconfig` `^0.8.2` — `tsconfig.base.json` extends `/react` with `customConditions: ["source"]`, `types: []` | nodeloom |
| stylelint | `@coldsmirk/stylelint-config` `^0.8.2` + `lint:css` scripts | nodeloom (the CSS-shipping sibling) |
| commitlint | `@coldsmirk/commitlint-config` `^0.8.2` via `defineCommitlintConfig()` | all |
| husky | `commit-msg` → commitlint, `pre-commit` → lint-staged, `pre-push` → `pnpm typecheck && pnpm test` | inkstone/nodeloom |
| release | `cliff.toml` + `RELEASING.md` + `scripts/version.ts` (jiti) + `version:{patch,minor,major}` scripts | inkstone |
| package.json shape | `exports` with `source` condition, ESM-only `types`/`default`, `files: ["dist"]`, `publishConfig` stripping `source`; styles shipped as `"./mantine/styles.css"` and `"./math.css"` with `sideEffects: ["*.css"]` | inkstone + nodeloom-mantine |
| example app | Vite `8.3.4` + `@vitejs/plugin-react` `6.1.2` | — |
| list virtualization | `@tanstack/react-virtual` `^3.14.18` (the transcript) | ledger (mantine), vef-framework-react |
| math | `katex` on the line `rehype-katex` renders with (`^0.16`): the stylesheet `math.css` imports must be the renderer's own, so the two move together | — |

## 8. Naming ledger

Every significant public name, with rejected alternatives and rationale. Rule of thumb: **the AI
SDK's word where the meaning is the same**, else the field's; a word of our own needs a reason that
fits in a sentence.

**A value is made by its constructor, given each optional part by `with_<part>`, and read by `<part>()`**
(`is_<part>()` for a yes or no). A builder and a set take what joins them by its bare name:
`Assistant::builder(…).relay(…)`, `ToolSet::new().tool(…).approval(…)`, `Question::new(…).option(…)`. A bare
setter takes the name its reading needs, and one half of a pair then has to be called something else.

| name | rejected | rationale |
| --- | --- | --- |
| **drawboy** | — | The weaver's assistant, who pulled the cords the weaver called for: the assistant that works any loom. |
| `drawboy-host` (crate) | keeping the runtime in `drawboy-axum`; `drawboy-runtime`, `drawboy-kit` | The runtime is what a *host* embeds, whatever its web framework; putting ports in the axum crate made `drawboy-postgres` depend on axum. `-runtime` collides with async-runtime vocabulary; `-kit` says nothing. |
| `Principal` | `UserId`, `Owner`, `Actor` | Security vocabulary for "who a request acts for", established by the host's authentication — not necessarily a user (a service account, a tenant). Stores call the same value `owner`. |
| `TurnContext` | `TurnHandle` (v1), `TurnInfo` | What a turn's hooks read: the trusted principal and host context, and the untrusted client context. v1's `TurnHandle` wired tools to rig; tools now take a `ToolContext` per call, so the turn-level value is plain context. |
| `HostContext` | facts carried in the client context; a field per fact on `Principal`; a type parameter of the `Host` | What the host's middleware established of a request beside who it acts for — trusted, opaque to drawboy, read back by type. The client context is untrusted, so a host must never take such a fact from it; `Principal` is an identity stores compare, and a fact of one request is no part of it; a type parameter would infect every handler (the reason ports are `dyn`). |
| `Host::prepare` / `TurnSetup` | a hook for each of the prompt, the tools, the context document, the policy, the directives (0.6); `configure`, `begin`; a `before_turn` guard beside them | One decision, made once, where the host may wait and may say no: seven synchronous hooks could do neither, and each guessed what the others had read. It prepares a turn that has not begun, which `begin` would claim; what it gives is the turn's setup. |
| `HostRefusal` (`invalid`, `forbidden`, `conflict`, `too_many_requests`) | an HTTP status the host picks; one free `reason` string; a refusal enum of drawboy's own | The kinds say what a refusal is about, for any adapter, HTTP or not; the code and the words are the host's, since only it knows what it refused. Any error converts, so a hook reads its database with `?` — and is told to nobody but the log. |
| `Models` / `Models::managed(store)` / `ManagedModels::with_seed` | `env_bootstrap` (0.6); a `ProviderStore` every host must bring; `Models::dynamic`; `Models::with_seed`, which models named in code would drop | A host that names its model in code needs no store and no settings page, and one with an operator says who manages it. The seed is what a store starts from, wherever it was read — the environment was one place among others. Opaque, so several models named in code can come without a break. |
| `ModelConfig` | `AssistantConfig` (0.6), `ProviderConfig` | It configures a model at a provider, never the assistant. `ProviderConfig` is the operator's stored provider. |
| `AssistantBuilder::memory` / `scoped_memory` | `memory_scopes(scopes)` beside `memory(store)`; `Memory::in(store).with_scopes(…)` | Scopes are of a store: given alone they would be dropped without a word, so they are given with it, and no order of calls says anything wrong. |
| `MemoryScopes` | two hooks of the `Host` (0.6), `memory_scope_key` and `validate_scope_key` | Naming a scope and judging a name are one concern, a host without scopes has none of it, and each may wait. |
| `MemoryScope::Global` | `Platform` (0.6), `Shared`, `Everyone` | What every conversation reads, whatever the host is; "platform" was the word of one host. |
| `ToolOutput` / `ToolError` | `Value` for both, told apart by an `error` member; `ToolResult`; `ToolOutcome` returned by the tool | What a call came to stands in the type, so a value may hold a member named `error`, and an error may be of the host's own shape. `ToolOutcome` is the record's word, and says more than a tool can (denied, not executed). |
| `ToolError::unknown` | a third variant beside `Ok` and `Err`; `timeout` | "It may have taken effect" is a kind of not knowing the end, whichever cause; a tool that waited in vain for a remote change is the one that knows it. |
| `HostRefusal::unavailable(error)` | `fault`, `internal`; an error type of drawboy's to convert | What the wire already says of it (`503 host_unavailable`), for a host that failed and has only a sentence to say so. `?` says the same of an error it has. |
| `MemoryTools::detached` / `TurnContext::with_memory_tools` | a memory store that keeps nothing; a whole assistant over the in-memory stores; `TurnContext::new` with the tools in it | As `ToolContext::detached`: the tools as they are, with nothing behind them. A turn is told that it keeps memory, since one that keeps none must be askable too, and a call says that nothing was kept rather than pretend. |
| `ApiKey` | `SecretString` of a crate; `String`, redacted by hand wherever one is held | It says whose secret it is, and one `Debug` redacts it for every type that holds one. `expose` is what reading it is called everywhere, so each place that does can be found. |
| `check_provider_id` / `InvalidId` | a `ProviderId` newtype; a panic; a check as the seed is adopted, and none for models named in code | One rule where the id is given. A newtype would stand in every store, view and draft to guard one character. |
| `ToolContext::detached` | `for_test`, `mock`; `Default`; a trait a test implements | It is detached from a turn, whoever calls: a test, or the rest of the host. `InteractionError::NobodyToAsk` is what asking then finds. |
| `ToolSet::approval_for(name, input)` | `asks -> bool`; `needs_approval`; the policy handed back | It answers in the policy's own word, and `None` for a tool the set does not have, which a `bool` would call "does not ask". |
| `MAX_DISPLAY_BYTES` | `VIEW_BUDGET`; `SUMMARY_BUDGET` (0.6); no public name | Named by what it bounds: a display, or what stands in its place. Without it a host whose display must arrive whole had to guess. |
| `ToolOutput::with_image` / `ToolImage` | an output that is a list of parts, text and images alike (MCP's `content`, the AI SDK's); an image as base64 within the value; one image alone | A tool's answer is a value its host reads by its members, and pictures of it: parts would have every tool wrap its value, and every face unwrap it. Within the value, an image was text to the model, cut to fit the view and weighed by its base64. `ToolImage::new` reads the format off the bytes, so none is declared, and holds one to what a provider takes. |
| `images` / `ShownImage` | data parts the host emits and draws; `attachments`; a bare list of addresses | What the model saw is part of what the call came to, so the frame and the part carry it and a reload shows it. An attachment is what a user sends. An object, since an image may come to say more of itself. |
| `confirmImages` | `beforeUpload`; `onImagesAdded`, which could only take them out again; a list of files to hand back; a question put before the file picker alone | Nothing is uploaded: images come into a draft, picked, pasted or dropped, and one question stands before all three. It is asked before a file is read, and answers whether they come in; whatever is said to the user is the host's. |
| `display` | `summary` (0.6), `ui`, `details` | What a view is given in the place of the output. A summary is one use of it; a count, an address or nothing are others. |
| `prepare_input` / `check_input` | `prepare_arguments`, `check_arguments` (0.6) | `input` is the word everywhere else: the schema's, the frame's, the card's. |
| `ToolSet::approval(policy)` / `Approval` | `tool_requiring_approval` (0.6), per tool; `needs_approval` on `Tool`; a list of names | Whether a call asks depends on the call — its input, the person, the turn — and is the host's word on its turn, never the tool's on itself. `Approval::{Required, NotRequired}` reads at the call; a `bool` would not say which way it goes. |
| `ToolSet::check` / `ToolSetError` | panicking as the set is built (0.6); `build() -> Result` | Tools made from data (an MCP server's) are not a programmer's error. A chain that cannot fail stays a chain, and the turn is refused whole rather than run without a tool. |
| `Tool::effect` / `ToolEffect` | `mutating() -> bool` defaulting to false (v1) | Required, two-valued, and named for what matters (does calling it change the world?): a default of "read-only" silently opted a tool out of record-before-execute. |
| `ToolContext` | positional call args, `CallHandle` | A call's capabilities in one value: its id, its data sink, its interactions. |
| `TurnJournal` | `TurnCheckpoint` + `LeaseProbe` closures (v1) | One seam for the turn's durable moments (checkpoint, re-arm) whose answers are one go/no-go vocabulary (`Recorded` / `Superseded` / `Unavailable`). |
| `Entry` / `StoredEntry` / `ENTRY_FORMAT` | persisting rig `Message` JSON (v1) | The transcript is the audit record: its schema must be drawboy's own and versioned, so a dependency upgrade can never reinterpret (or wipe) history. |
| `FoldRecord` / `FOLD_FORMAT` | `summary` + `summary_upto` columns (v1) | A fold is an event with a position: recording it is what lets the view show the seam after reload. |
| `Occupancy` (`tokens` + `source`) | a bare token count | Whether a gauge is the provider's report or an estimate is part of its meaning — persisted with it. |
| `ModelFacts` / `ModelSettings` | `supplement`, per-field overrides | Facts are what the provider reports about a model (measured on save); settings are the operator's choices. Resolution order: facts > models.dev > LiteLLM exact/fuzzy > default. |
| `HttpClient` / `SharedHttpClient` | taking a `reqwest::Client` (v0.3); exposing rig's `HttpClientExt` | Every provider call — a round, a listing, a probe, the catalog — rides the host's own client, so a host with its own HTTP stack and trust roots links no second one. The seam speaks the `http` crate's types and a closed `HttpErrorKind`, never rig's (hosts never import rig); `HttpClient` is what a host implements, as `opentelemetry-http` names it, and `SharedHttpClient` the cheap-to-clone handle, as `aws-smithy` names its own. The `reqwest` feature, on by default, gives a host that brings none `SharedHttpClient::reqwest`. |
| `ManagementError` | reusing provider-request failures | Management calls (listings, probes) fail differently from turns (`Unreachable`, `Refused`, `Malformed`, `Unsupported`) and are shown to operators, not models. |
| `StoreError::{Transient, Permanent}` | `StoreError(String)` (v1) | The runtime must not retry a permanent failure (a rejected value) as if the database blinked. |
| `Relay` / `LocalRelay` | `InteractionRelay` / `NullRelay` (v1) | It now carries cancels as well as answers; `LocalRelay` says "everything is local", which is exactly its semantics. |
| `drawboy_postgres::migrate` | `bootstrap_schema` (v1) | The schema is versioned now (checksummed migrations under an advisory lock), so the verb is the standard one. |
| `Interaction` | `ParkedInteraction` beside a frame's own fields and a part's `asked` (0.6); `Card` | One shape wherever a card is spoken of: the frame, the part, the record, the journal. Its answer joins it, and is the very body that was posted. |
| `Verdict` (`Approved`, `Denied { reason }`) | `approved: bool` beside an optional text; `words` (0.6), `feedback`, `message` for the reason | An approval cannot carry a reason, and the type says so. `reason` is the word of the AI SDK, assistant-ui and the Responses API for the same field of the same answer; `message` names a chat request's text and an error's here. |
| question and option `id`s | answering by a question's text and an option's label (0.6) | What is read may be translated, repeated or mended; what is answered may not. An option's label is its id until it is given one, so the short form stays short. |
| `interactions` on the record and the part | the host's registry saying which tools ask; `asked` and `words` (0.6) | What the user was asked, and what they answered, is a fact of the call, not of its tool: a refused input never reaches a card, and a tool may ask from inside a read. Recorded whole, it survives a tool renamed or no longer gated. |
| `output_unknown` / `not_executed` | one `interrupted` with the summary telling which (0.4); `interrupted` for the second (0.6) | "It may have happened" and "it did not" call for opposite things of the user. A call that never ran was not interrupted; a round can be, and keeps the word. |
| `Frame` | `AssistantEvent`, `StreamEvent` | PROTOCOL.md calls them frames; the enum is that contract's Rust form. |
| `turn_start` / `finish` / `abort` vs `error` / `retry` | `session` / `done` | AI SDK alignment where semantics match; a runtime termination is machine-readable (`abort`), a failure display-ready (`error`); `retry` makes a provider hiccup visible instead of a silent pause. |
| `tool_input_*` / `tool_output_*` states | `tool_call` / `tool_result` | The AI SDK part states, adopted with its state machine; `input_streaming`, `output_unknown` and `not_executed` complete it. |
| `interaction_request` / `interaction_resolved` | AI SDK approval states alone | Question cards have no tool-state equivalent, and both kinds share the REST answer path and the relay. |
| `data` frame with `data_type` | AI SDK `data-*` tags | A closed `type` vocabulary keeps both sides a plain tagged union. |
| `UiMessage` / `parts` | `DisplayMessage` / `segments` | Names the shape after its consumer; `parts` follows the AI SDK anatomy. |
| `TurnErrorCode`, `NoticeCode`, `RefusalCode` | a `Lexicon` of a server's phrases (0.3 to 0.6), chosen per request | The server answers codes, each a closed set, and whoever draws says them once, in the reader's language. Words chosen on the server were the view's words kept in the wrong place, and an untitled session had to be given a title. |
| `Assistant` + `AssistantBuilder` | `Drawboy`, `Engine` | The one object a host builds and mounts; `Engine` would overclaim (the engine is `run_turn`). |
| `chat_router` / `admin_router` | one `router()` (v1) | Two audiences, two authorization boundaries — the split makes the boundary the host's explicit decision. |
| `createAssistantClient` / `createAdminClient` | one client with admin methods (v1) | The admin client talks to the operator mount; a chat client never holds operator capability. |
| client `status: "observing"` | a `turn_still_running` notice (v1) | A turn the server runs without this view's stream is a state the view is in (sends queue, stop works), not a message. |
| `send` / `submitDraft` | one `send` that answered a waiting approval; `submit`, `sendDraft` | `send` is what a host's own code calls with words of its own, which must never decline a card the user has not answered. Enter is another act, on the draft, and is named for what it is done to: what it comes to depends on what waits. |
| `SendOutcome` (`sent`, `queued`, `failed`, `refused`) | a boolean; `completed`, `rolled_back`, `answered`; a rejection | It answers the one question the caller has: where the words are now. Each value is one place — the conversation, the queue, the draft, the caller's hands — and it is known as the message lands, not as its turn ends, which is `status`. |
| `answerInteraction(id, answer)` / `AnswerOutcome` (`landed`, `stale`, `failed`) | an answer to whatever card waits; `delivered`, `relayed` | A card can be answered, replaced and answered again within a second: an answer names its card or it may approve another. `delivered` and `relayed` are how the server passed it on, which no view can act on. |
| `draftObstacle` / `messageObstacle` / `answerObstacle` | `canSubmit`, a boolean; `validateDraft`; checks in the composer; a `limits` obstacle while the status is unread | What stands in a message's way is the server's rule read ahead of it, so it is one function of the state in the core: the composer says it, the send is held to it, and a host without the kit has both. It names what is in the way, with its figures, since a boolean leaves whoever wrote the message guessing. While the status is unread nothing is known to be in the way, and what a user submits waits for it to be read. |
| `Draft` / `state.draft` / `setDraft` | the composer's own state, with `handedBack` / `takeHandedBack` to give words back to it and `fillDraft` to put some in | What the user is writing outlives the component that draws it, and has four writers: the user, the host, a send that never landed, a queue withdrawn. One field that all four write needs no protocol for handing words over, and a composer is then a view of it. |
| `AssistantError` / `state.error` / `onError` | `AssistantNotice` / `notify` | What a request met is an error; a notice is already a part of the transcript, saying why a reply stopped. Nothing to fold is no error: `compactSession` resolves `"unchanged"`, and who asked says so. |
| `onSessionChanged` | `sessionCache` (`read`, `write`, `invalidate`) | A cache of the host's between the client and the server made a second record to be wrong. The client reads the server, and tells the host what changed. |
| `useAssistantSelector` | only `useAssistantState` | A component subscribes to the slice it reads; whole-state subscription re-rendered every component per token. |
| `fenceRenderers` | hard-wired mermaid/math | Fenced code renders through a registry (a formula's source by default; a host adds or turns off languages). |
| `"hidden"` in `fenceRenderers` | a renderer that returns nothing; a list beside the registry; a part of its own, cut from the prose on the server; follow-up questions as a feature of the kit | A fence the model writes for the host has its one entry where every fence has, and `"hidden"` is what `display` says of a call. A renderer that draws nothing left the fence in what is copied and in the blocks a reply is made of, and on the screen while its opening line was being written. What it holds is the host's affair: questions to ask next, a chart's data, a patch. |
| `messageFences` | `fencesOf(text)`; the fences handed to a callback as they are drawn; a rule for each host to find them by | The host reads what it asked the model for off the message, by the parse prose is drawn with, whether or not the message is mounted. `closed`, CommonMark's word for a fence with its closing line, tells one the reply was cut short in: half a patch looks like a whole one. |
| `shownMessage` | `messageText(message, ui)`, `transcriptBlocks` and the renderer each leaving the fence out; `visibleMessage` | What the kit draws, what it copies and whether it says that the reply is at work go by one message, which has nothing of the fence left to disagree over. A message in and a message out composes with whatever is made of one, a host's own drawing too. |
| entry `/fences` (`messageFences`, `shownMessage`) | both in the main entry, left to the host's bundler to leave out; in the kit | They read Markdown, and need no component library. In the main entry they cost every host a parser: `marked` says nothing of its side effects, so no bundler drops it, and a chunk the entry shares with the kit is bundled whole. A test reads what each entry brings off the built package. |
| entry `/mantine` beside the main entry | two packages; the kit at the root and a `/headless` entry beside it; `/ui`, `/kit`; Mantine a required peer | The main entry is what a host that draws with something else takes: no component library is reached from it, and a test holds that. The kit's entry is named for the library it draws with, which is what a host must bring, so that library is an optional peer. One package keeps one version and one release, and nothing in it hinders a split later. |
| entries `/mantine/mermaid`, `/mantine/html`, `/math` (`mermaid`, `html`, `math`) | renderers shipped on by default, a host turning each off with `null`; packages of their own (`@streamdown/mermaid`, `@streamdown/math`) | What executes or fetches as it renders is opted into, as Streamdown's plugins are: a renderer a host reaches from the main entry is bundled whether or not it is turned off, and math's stylesheet brings its fonts, which a host under a strict Content-Security-Policy refuses. Entries of one package keep one version and one release; a new package's first publish waits on its owner's own sign-in. What such an entry brings is an optional peer: the heaviest things the package names, which most hosts take neither of, and which one that does updates without waiting for a release of drawboy's. |
| `Conversation` (the virtualized transcript) | `Conversation` (scroll container) + `MessageList` (content) | Virtualization makes the scroll container and the list one concern: the virtualizer needs the scroll element, owns the follow-to-bottom, and measures every message — split across two components, both followed the tail and fought over it. |
| `AssistantDevtools` / `subscribeFrames` / `readSession` | `DevtoolsPanel`, `FrameInspector`; an `onFrame` adapter option | The devtools are one more compound over the same client: the frame log is a subscription (attached by whatever mounts it, no host wiring), and the parity check reads the server's record, as reconciliation does. |
| `ProviderConfig` (`id`, `kind`, `label`) | one configuration a kind, its kind its id (0.6); a minted id; the label as the id | What an operator set up is not what it speaks: two servers of one's own speak one protocol. The id is the operator's, readable in a choice's id and in a log; the label may change, and the kind never does — another kind is another provider. |
| `ModelChoice` / choice id `provider/model` | `model` alone; minted choice ids; operator slugs (`fast`, `deep`) | What a user picks among, named by its provider and model id: unambiguous across providers, stable while the model is offered, and derivable from a transcript entry's `Origin` — so a conversation's last model is read from its record, not stored beside it. Slugs would survive a model upgrade, at the price of one more thing to configure and no way back from the record. |
| offered models (`OfferedModel`, `ProviderService::offer`, `PUT /config/offered`) | per-user model settings; a flag on each provider config; the model list in the `Host` trait | The operator's runtime list, beside the default the active provider already names: configuration is runtime state here, and one ordered list, whole-replaced, is what a settings form edits. Each entry rides a provider configuration, so keys stay per endpoint. |
| `ModelPicker` / `selectModel` / `currentModel` | keeping `ModelChip` (the operator's switcher trigger); a per-send model option only; `admin` and `settingsLink` on the panel | The composer's model control is the user's. An operator's switcher (the deployment's default) is composed with it by a host that wants it, through `onSwitchDefault`: a panel every user sees carries no prop for the few. The pick is view state in the client (`model`), and `currentModel` resolves it against what the status offers, falling back to the default — one rule for the picker, the composer's image input, the gauge, and every send. |
| `ToolFace` / `defaultTool` | `toolDetail` and `interactionRenderers` beside the faces; a `*` key among the tools | A tool nobody named still has a face, and it is the same one: whatever can be said of a tool can be said of all the rest, member by member. A registry per member grows with the members; a `*` key is a string that means something, in a record keyed by names a host does not choose. |
| `ToolCallProps` (`call`, `waiting`) / `ToolCardProps` | the part spread into props; an input alone for some and the part for others; `InteractionCardProps` | Whoever draws or names a call is given the same thing, so what works for one member works for the next. `call` is the wire's own part, narrowed by its `state`; a view model beside it was a second shape of one fact. |
| `WaitingCard` | `InteractionCardProps`; `pending`, `approval` | The card with the way to answer it, bound: a component that holds one cannot answer another. It is there exactly while the card waits, so its presence is the question whether it does. |
| `Said` | `ToolPhrase` for the type; `ReactNode`; a component type | Words, or what draws them. The function is called inside a component that stays, so one written inline keeps its hooks and mounts once; `render`, `detail` and `card` hold what a user types into, and are components. |
| `display` (`grouped`, `standalone`, `hidden`) | `silent`, `hidden: true` with `inline: true`; a `done` that says nothing; `collapsed` | One question with three answers, which two booleans would answer in four. Leaving a success unsaid by saying nothing of it made the kit watch what was drawn to know whether a line was empty; a call to be left out is now said to be. A function of the call decides where one tool's calls differ. |
| `showReasoning` | `reasoning: "hidden"`; hiding it by `display` | The model's reasoning is no call, and has no name to give a face to. |
| `description` | `criteria` with `failure` | Both were the line beneath, one for how a call went and one for how it failed; a function of the call tells them apart, and an unknown end too. |
| `Activity` / `doing`, `done`, `result` | `ToolGroup`, `Steps`; a `verb` with tenses; one `summary` callback; `found` | The line says what the assistant is doing, then what it did: activity is that, and a "tool group" is already the engine's word for deferred tools. The words are the host's sentence by sentence, since no pattern conjugates a verb in every language. |
| `transcriptBlocks` / `TranscriptBlock` / `worksUnseen` | `blocksOf`; `groupParts`; the rule inside the kit | How a message's parts stand is a rule and not a drawing, so a host without the kit has it too. `worksUnseen` names what the view must then say itself: that the reply is at work, where nothing drawn shows it. |
| `ToolSaid`, `ToolOutcome`, `ToolSubject`, `ToolIcon`, `ToolPhrase` | a `useToolWords` that returns strings | A phrase of the host's may use hooks and may throw, so it is rendered, inside a boundary, and never read. `ToolPhrase` draws round what is said only where something is. |
| `errorWords` / `turnEndWords` | the words inside the banner and the line | The words for a code are the locale's, whoever draws them. |
| `CallLine` / `CallCard` | `ToolCard` for both; `WaitingCard` for the second | One call in a line of its own, and the card in its place while it waits on the user. |
| `ToolFace.detail` / `ToolJson` | a `debug` flag; `renderInput` + `renderOutput` | What a call asks and left, in full, is one thing the host draws once — for the card that asks and the line that opens. The JSON the view was given is one such detail, asked for by name. |
| `useSend`, `useSubmitDraft`, `useTurnOptions` / provider `getContext` | `getContext` on the panel, the composer and the suggestions each; `useTurnContext` | One seam reads the host's context as a turn begins, whoever begins it: a question asked again from a failure's line needs it as the composer does, and so does a fold. It is read as the options an act takes, so that another option is no other hook. |
| `askAgain` | `retry` | `retry` is the engine's word for a request tried again within a turn. This is a new turn: the same question, under the record of the first. |
| `useFocusComposer` | a `focusComposer` on the client; a ref on `Composer` | The cursor is the page's, so the seam is the provider's, not the framework-free client's; a ref would reach only a host that mounts the composer itself. Asked before a composer stands, it is done once one does. |
| `useViewState` | plain `useState`; `usePersistentState`, `useRetainedState` | It is `useState` for a *view* choice (an opened card, an expanded block), kept per place in the transcript so a message remounted by the virtualizer reads it back; "persistent" would promise storage beyond the transcript. |
| `--drawboy-*` CSS custom properties | `--dwb-*` | Matches nodeloom's full-name convention. |
| `<AssistantPanel>` / `<AssistantDrawer>` | `<Drawboy>`, `<ChatPanel>` | Formed compositions: the panel fills its box; the drawer docks it as a non-modal side panel. |
| `toolbar` in place of the kit's own | a slot after the model picker and the gauge; `showModel`, `showGauge` | A slot that only adds cannot take away, and a flag for each thing to be taken away never ends. A host replaces the toolbar and gives back what it wants of it. |
| table names `drawboy_*` | `assistant_*` | The library must not squat generic names in a host's schema. NOTIFY channels `drawboy_answer` / `drawboy_cancel`. |

## 9. Decision log

**Own the tool loop; rig is transport.** v1 ran rig's multi-turn agent and persisted rig's message
serde shape. Both failed at the root: a rig upgrade changed the tool-result shape (history would
have parsed as empty and been overwritten), rig interpreted tool outputs (`response` keys dropped
`error`), Ollama's empty call ids collided, and record-before-execute depended on rig's poll
timing. drawboy now calls `CompletionModel::stream` once per round and owns everything else — the
transcript, call ids, the loop, the checkpoints. rig stays behind `Transport` (request shaping per
provider: token limits clamped to the window, thinking/effort parameters, caching keys).

**Provider-aware replay.** Entries replay per target provider: its call-id rules, whether its
reasoning (and signatures) can be replayed, image support, Ollama's tool names, the Responses
API's item ids. A session keeps working when the operator switches providers.

**Recorded fixtures instead of generated TypeScript types.** ts-rs was planned; the siblings use
no Rust→TS codegen, and JSON-imported fixtures cannot type-check discriminated unions anyway.
Instead the Rust side records real turns and every REST answer, and the TypeScript tests replay
them with strict equality — which catches semantic drift (a reducer rule) as well as shape drift.
`parseFrame` enforces a required-fields table that is exhaustive over `Frame` by construction.

**The runtime is its own crate.** Ports and the lifecycle live in `drawboy-host`; the axum crate is
an adapter. `drawboy-postgres` no longer depends on axum, and a host on another framework reuses
the whole runtime.

**Every response carries the protocol header.** So a client can tell drawboy's own refusal (the
turn never existed — roll back) from a gateway's `5xx` (unknown — read the session back).

**Clients mint new session ids.** A send whose answer is lost is reconcilable only if the client
knows which session to read; minting the id client-side makes the first message of a
conversation as recoverable as any other. The session's latest ids settle most lost sends; when
another turn followed the send, the client asks for its message by id
(`GET /sessions/{id}/messages/{message_id}`) — a later message proves nothing about an earlier
one, and the words of a send go back to the draft only on the record's word that it was never
recorded.

**Opaque string ids.** Every resource id is a string compared by equality; client-supplied ids are
bounded at the boundary. The fencing token stays a `Uuid` — an internal credential.

**dyn ports over generic routers.** One assistant per process; monomorphization buys nothing,
while type parameters would infect every handler and every host.

**`SettingsStore` folded away.** Ports describe capabilities, not tables: the toggle and pointer
are provider state, the policy is memory state (Postgres keeps one settings table underneath).

**The stored API key belongs to its endpoint.** A draft that changes the base URL must bring its
own key — the stored one is never sent anywhere else (a request-supplied URL would otherwise
exfiltrate it).

**Provider keys are stored in plaintext — by decision, not by omission.** The key is a credential
the server must present verbatim on every request, so encrypting it at rest would need a second
secret the same server holds anyway: it protects the key only from someone who has the database
and not the server, and that copy of the database is the deployment's to protect (access,
backups, disk encryption). What drawboy does guarantee: no API returns the key (reads carry
`has_api_key`), no `Debug` prints it (`ApiKey` redacts itself, wherever it is held), a request never carries it
anywhere but the endpoint it was entered for, and an operator replaces or clears it but never
reads it back.

**A provider is one of rig's wires.** rig-core 0.44 binds a provider's wire (OpenAI Responses,
Chat Completions and its dialects, Anthropic Messages, Ollama's native `/api/chat`) to the host's
own HTTP client (`SharedHttpClient`), which drawboy hands it behind rig's HTTP seam, and adapts
every request's history to its target wire itself: whether a round's provider items still match the target (same API, provider, model, and —
where the wire binds them — the same tools and system prompt), how call ids and media must be
spelled there. drawboy keeps the policy of which rounds are offered natively at all (the replay
module's: the current turn, from the last tool-set change on) and persists each round's
provider items verbatim beside its canonical fields (`ENTRY_FORMAT` 2), so a same-model replay
hands back exactly what the provider issued. The engine's tests script rounds in drawboy's own
terms (`transport::scripted`); the over-the-wire suite drives rig's real wires against the mock
provider.

**Any OpenAI-compatible server is a provider.** `openai_compatible` speaks OpenAI's Chat
Completions API at an endpoint the operator names — a self-hosted model (vLLM, SGLang,
Xinference, LM Studio, llama.cpp's server), a gateway, or a vendor's compatible API (Qwen on
DashScope, Kimi, Doubao on Ark). It has no endpoint, model, or catalog of its own, so a
configuration names both, the key is optional (sent only when there is one), the model list is
the server's own (uncurated), and the window is the one the server reports serving
(`max_model_len`, `context_length`) — Replace semantics, as for Ollama. What a configuration still
lacks before it can run (`Missing`: its key, its endpoint, its model) is one rule in the core that
the host's activation check, the seeding of a store, the connection test, and the admin config
(`ProviderConfig.missing`) all read.

**A seed, not an override.** The model a managed store is seeded with (`ManagedModels::with_seed`) is adopted
the first time any provider operation runs, only while nothing was ever saved, and never overwrites a
stored row.

**A turn's own hook runs under its lease.** `prepare` could have been asked before the session is
claimed, which would leave nothing to undo; but a host that reads the conversation's own state to
decide would then decide on a state another turn may be changing. So it is asked with the session
held. What that costs is undone in one place: a release removes a session in which nothing was ever
recorded, and the conformance suite holds every store to it. A replica that dies while a first message
is being prepared leaves its empty session behind, unlocked once the lease lapses; the same id takes
it up again.

**The relay is listened to from the first turn on**, not from `build`: a card and a cancel concern a
turn that runs here, everything recorded before is collected as the listener connects, and an assistant
is built without a runtime around it.

**The transcript is virtualized** (TanStack Virtual, end-anchored). A long conversation mounts
only the messages near the viewport. The virtualizer follows the tail while the reader is within
the pin threshold and keeps what is being read in place while messages above it are measured —
in both scroll directions (its default skips a remeasure while scrolling up, exactly when a
diagram above the reader renders). Only a scroll that *settles* away from the end drops the
follow, so its own corrections never unpin; a viewport resize keeps a reader at the bottom by
where they stood before it, never by the lagging follow. The messages holding the reader's focus
or a text selection's ends stay mounted wherever the transcript scrolls (a modal opened from a
message traps the focus, so the modal survives too). Measurements apply in the next animation
frame: Mantine's ScrollArea observes its content, and a height written inside the
ResizeObserver callback would leave that observation undelivered. A hidden panel (the drawer
stays mounted while closed) lays out at zero, which the transcript ignores rather than taking
for a size; hidden, it neither follows nor drops the follow (the virtualizer would judge a
zero-height viewport "at the end"), and shown again it goes by the follow as it stood. What the
reader chose inside a message lives in view state addressed by message, part, markdown block,
and fence, so it survives the unmount; a message's view state and measured size are kept under
its place, renewed when a rolled-back send vacates it. Diagrams render as soon as they mount
(out of view, where the change of size is absorbed) and keep their render — or their failure,
never parsed twice. Only the latest message is a live region, so history mounting on a scroll is
never announced; transcript errors are notes, not alerts, for the same reason. Measured against
the whole-transcript rendering on a 300-message session (headless Chrome, 2026-09-30): opening
settles in 0.36 s instead of 1.3 s (the longest main-thread block 0.14 s instead of 0.74 s), the
page holds 315 DOM nodes instead of 11,205 and 37 MB of heap instead of 121 MB, and a 10-second
streaming reply runs without a long task where the whole transcript produced 21 (1.7 s). Scrolling
back through history at a brisk wheel pace mounts messages without a long task; only a scroll
far faster than a hand (24,000 px/s) meets a few (0.2 s in all), as heavy messages mount.

**A stop names its turn.** `POST /sessions/{id}/cancel` carries the message id that started the
turn, and the store records the request only against that turn — a late stop (pressed as a
queued follow-up went out, or delivered after a failure) never stops the next one; the relay's
broadcast and the replica's registry match on it too, and a turn's registration is removed only
by its own guard. A stop pressed before `turn_start` does not drop the request (the server would
read a dropped stream as a client that left, `client_gone`): the client asks at once, by the ids it
gave the turn, and once more when the turn starts where the server did not know it yet, dropping the
request only when it stays silent. A stop against a watched turn wakes the watch. And a cancel that reaches a
call while it waits — for its approval, or carried in by the lease writes before it runs — stops
it before it runs.

**Users choose among offered models.** The active provider's configured model is the default;
the operator may offer more beside it (`PUT /config/offered`), each riding a configured provider —
its endpoint, key, and settings, with the model's own facts measured on save — and a provider's
delete withdraws its entries. A request names its model by choice id (`provider/model`); one the
status does not list is refused before the turn exists (`409 model_unavailable`), so a model
nobody offered is unreachable from a request and a withdrawn one never runs silently in another's
place — the client reads the status again and falls back to the default. Every send carries the
model the view shows (a queued message keeps the one it was sent to), manual compaction sizes the
fold for it, and the gauge measures against its window. What a conversation continues on is read
from its transcript: the latest reply's `Origin`, surfaced as the session detail's `model` —
nothing stored beside the record. The system prompt, tools, and keys stay the deployment's;
per-user prompts, per-tenant keys, and per-choice settings (an effort level as its own entry) are
not modelled.

**Evals grade behavior, not wording.** The behavioral evals (`evals/`) drive the engine the way
a host does, over a small notes app: each case checks what the model did — the calls it made,
their inputs and outcomes, a fold's executed-actions ledger — deterministically, and leaves only
what no check can decide (does the reply claim a change the tools refused? does the memo keep
every fact?) to a judge model and one criterion. They need a real provider, so they run on
demand, not in CI; their own tests script a mock and run offline.

**Prose is read as its language is written.** CommonMark tells a mark that opens from one that closes
by the spaces and the punctuation around it, which Chinese, Japanese and Korean write otherwise:
`**状态：**已批准` stood with its asterisks, and a bare address ran on through the rest of the sentence. A
model writes both all the time. So emphasis and strikethrough are read by the CJK-friendly amendment
([markdown-cjk-friendly](https://github.com/tats-u/markdown-cjk-friendly)) and an address ends at
full-width punctuation, both through `@streamdown/cjk`, and a reply still being written is completed by
the same rule. It is no option: where no such character stands beside a mark, nothing changes, and a
host would learn of an option from its readers.

**Markdown is untrusted.** Model output can be prompt-injected: remote images never load unless
the host allows them, links open in a new tab without the opener or the referrer, single-dollar
math is off (currency) — math itself, diagrams and previews only where the host opts into them —
and HTML runs only on request, sandboxed (an opaque origin under a CSP
that forbids fetching). That CSP cannot forbid the preview's frame navigating itself, so the
panel shows only the preview's own document: its first script, gone before the snippet runs,
posts a per-preview nonce on load; the frame stays hidden until a load is matched by it, and a
load without it — or any load after it — closes the preview (a page opened after the preview's
own load shows until its own load: no event reaches the panel sooner). Mermaid fetches while it
renders (image shapes, actor icons, label `<img>`s, `url()`s in styles), so sanitizing its SVG
afterwards is too late: a diagram is judged from its source first — conservatively, through
mermaid's entity codes and the escapes between the source and the page — and one that could
fetch renders only on request, once its message is finished (its requests carry the page's
referrer policy: mermaid sets none per image); every render extends mermaid's `secure` keys, so
a diagram's directives and front matter bring no CSS, theme variables, fonts, or label-HTML
switch of their own. A host's Content-Security-Policy remains the guarantee beneath:
`img-src` for what loads, `frame-src` for where a preview can navigate (`srcdoc` itself is
exempt).

**The mock provider ships as a library** (`drawboy::mock`, feature `mock-provider`): the engine's
e2e harness, the example's offline model, and the playground's director. It speaks the DeepSeek
chat-completions dialect exactly.

**Session detail derives from the transcript on read**, windowed by `since` for reconciliation.

**pnpm catalog not used.** Siblings pin versions per package; drawboy matches.

**The Rust workspace.** Resolver 3, edition 2024, toolchain pinned (`rust-toolchain.toml`),
workspace dependencies with member opt-in, sqlx (never an ORM).

**License MIT.**

**`playground/` is a convention of its own.** The example is documentation; the playground is the
verification bench (every protocol state behind one dropdown, real-provider and Postgres modes).
Scenario selection rides `context.scenario`, so the director stays stateless.

**A denial may carry a reason, and the turn goes on.** Declining used to end the exchange:
the model was told not to retry, and the user had to say in a new message what they wanted instead —
about a call no longer in front of them. The answer to an approval takes a `reason` beside `approved:
false`. It travels as the answer does (its size limit, the relay), is recorded in the card's answer
(`ToolResultEntry::interactions`) before anything follows it, and reaches the model inside the call's result:
a user message is what opens a turn in the replay — its place decides which rounds go back with their
signed reasoning, and a round's results go back as one message after their calls — so one of its own
in the middle would move both. The result says whose words they are and what to do with them,
is never clipped to the tool-output budget, and folds as the user's own prose rather than as a tool's
output. There is no conditional approval: a changed call is a new call on a new card, so what ran is
always what was shown. Without a reason a denial is as final as it was. In the client that is what
Enter does with words alone while an approval waits (`submitDraft`), and never what `send` does: a
host's own message must not decline a card nobody answered. The words come back to the draft when
they do not go through.

**An answer is judged against its card, wherever it lands.** The turn journals the whole card, so any
replica can say whether an answer is of its kind, has one entry a question, in order, and chooses what
that question offers — once where one choice is asked for. A wrong one is refused (`422`) and the card
waits on. What `ToolContext::ask` answers was judged already, so no tool checks it again.

**What a view is given is clipped as data.** An output larger than 16 KiB is cut by shortening its
lists and texts, then by leaving members out, and `clipped` stands beside it: a face that reads
`output.rows` reads a shorter list, never a sentence written into it. The bound is the view's alone,
and public (`MAX_DISPLAY_BYTES`) for a display that must arrive whole; what the model reads is capped
apart, with its own markers. A tool that would rather choose what its
reader sees gives a `display`, which is recorded, so a reload shows the same — nothing included.

**A tool may answer in pictures as well.** An image stands beside the value, never in it: the model sees
it as an image wherever its provider takes one in a tool's result, and from the next message where none
does (rig's history adaptation); a model that reads none is told that one was there, so what such a model
must know stands in the value. The record keeps the images and the view shows them, whatever the
`display` says. They weigh in a request as a user's do, and leave it by the same rule, the oldest first
— but never one the model has not seen yet, and those of the running turn a few at a time, since each
that goes changes what a prompt cache holds from there on.

**The transcript tells what was done, not how it was called.** A run of calls is one line in words —
what it is doing, then what it did and what came of it — with the reasoning between them inside it; a
call that asked stands in its own place, its card there while it waits and one line of what came of it
after. The words are the host's by tool (`ToolFace`), then its default's, then the locale's for
drawboy's own tools, then the label. Arguments and answers as JSON are developer's material: `ToolJson`
draws them where a host asks (`detail`), and the default approval card names its arguments instead. The
grouping is a pure function of the parts (`transcriptBlocks`), so a restored conversation groups as it
streamed.

**Where a call stands is the host's to say, and what the reader is owed is not.** A developer's tool
wants every call in a line of its own; a support desk wants none. `display` says it, for a tool or for
all of them, by the call where that matters. Two things it cannot undo: a call that asked the user is
never hidden, since the user's own decision is part of what happened; and while what runs is hidden the
reply still says that it works, since a reply that says nothing reads as one that broke. A tool that
draws itself (`render`) is seen though the default hides the rest: the host took the trouble. None of
it keeps anything from the reader, who is sent the whole conversation: what they may not see, no tool
of theirs should read.

**The entries are measured by six hosts.** A developer's tool, a support desk with a refund card, a
panel without Mantine, a view without React, a face for a tool made at run time, and questions the model
offers to be asked next are each written in `hosts.test.tsx` as their host would write them, over the real
client and the frames of the wire. A change that makes one of them longer is a change of the design.

**A waiting card is part of the transcript.** It stood in the panel's foot, apart from the call it was
about, taking half the panel. At its call it scrolls with the conversation, which costs two promises
the virtualizer has to keep: the message holding it stays mounted wherever the reader scrolls (what
they did in the card is in it), and the button that leads back to the latest says that something waits
there — whether the card is on view is observed, since it appears, grows and is shown again without a
scroll. It never takes the focus from the composer while it asks for an approval, since words typed
there answer it; it is announced to assistive technology beside the transcript, whose tail is busy, and
silent, while it is written — and not while it waits on the user, who has the card to read.

**An answer has landed when the stream says so, or the record.** The answer's request can lose its
response after the server took it, and "it did not go through" would then be false: the words would
stand in the transcript and in the draft, and a second Enter would decline the next card with them. So
the card stays, inert, until the stream resolves it with the very answer given; a request that broke
off is sent again — a card takes one answer, so twice is once. A `409`, to the first
sending or a later one, says only that the card no longer waits: another view may have given it the very
answer, or a network that cut the request may have cut the stream and ended the turn with it. The client waits for what can tell, the stream or the record read back once it broke
(`answer-delivery`), where the card stands with the answer it took: ours, and it landed; another's, and
it is stale. Where neither says, the words go back to the draft: said twice they cost a glance, lost they
are gone.

**A failed turn is asked again, not resumed.** The record is append-only, so asking again sends the
latest question as a new message under the failure (`askAgain`). It is offered on the line that says
why the reply stopped, while that is the conversation's latest word, for a cause that is nobody's
choice and left nothing unseen: never after a tool ran out of time, or where any call of the turn ended
unknown, since asking twice may do twice.

## 10. Non-goals

- No provider adapter layer of drawboy's own (rig transports); no browser-direct provider calls or
  client-held keys.
- No client-owned history; no client-executed tools; no resumable streams.
- No admin panels in `@coldsmirk/drawboy-react` (provider, offered-model, and memory settings are
  the host's surface); the `ModelSwitcher` (the deployment's default) is an operator affordance a host
  composes, over an `AdminClient`. Users pick among the offered models with the `ModelPicker`.
- **A card does not outlive its page, or a deploy.** A turn waits on its card, holding its lease, its
  stream and its replica: when the client leaves or the server stops, the turn ends and the call is
  recorded as not executed. Most of the field ends the run at the card and resumes it from the record,
  which lets an approval be given tomorrow. drawboy keeps the turn whole instead: what was asked, what
  was answered and what ran are one run under one lease, and nothing runs that nobody is watching. The
  journal holds the whole card now, which is what the other way would need; it would be a decision of
  its own.

## 11. Known gaps / next steps

- **Real-provider coverage**: the evals and the playground have run against DeepSeek — switching
  one conversation between two DeepSeek models included; Anthropic (thinking signatures), OpenAI
  Responses (reasoning and `fc_` item replay), Ollama, and switching a conversation between
  providers are exercised by recorded fixtures only.
