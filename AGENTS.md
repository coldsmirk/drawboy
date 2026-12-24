# AGENTS.md

## Project overview

drawboy is an embeddable AI-assistant framework: any application mounts it.
One repo, two workspaces:

- **Rust** (Cargo workspace at the root): `crates/drawboy` (the core — the turn engine that owns
  the tool loop, tools/interactions, the versioned transcript and provider-aware replay,
  compaction/memory, the model-knowledge stack, protocol frames; rig-core 0.44 is only the
  provider transport; no web framework, no database), `crates/drawboy-host` (the
  framework-agnostic runtime: storage port traits, the `Host` seam, `Principal`, the fenced turn
  lifecycle, provider and memory services, the relay; features `in-memory` and `conformance`),
  `crates/drawboy-axum` (the HTTP adapter: `chat_router` / `admin_router`),
  `crates/drawboy-postgres` (sqlx adapters, migrations, NOTIFY relay), `examples/minimal-host`
  (the offline demo host), `playground/host` (the verification bench's host), `evals` (the
  behavioral evals: real model turns through the engine, graded; not published).
- **TypeScript** (pnpm workspace): `packages/core` (`@coldsmirk/drawboy-core` — protocol types,
  SSE parser, UiMessage reducer, `createAssistantClient`, `createAdminClient`), `packages/react`
  (`@coldsmirk/drawboy-react` — the provider, hooks and words, needing no component library; its
  `/mantine` entry, under `src/mantine/`, the Mantine 9 components, which import from what stays
  and never the other way round; its `/fences` entry, which alone of the rest reads Markdown),
  `examples/minimal-host/app` (the demo UI), `playground/app` (the bench UI).

`docs/PROTOCOL.md` is the wire contract — **it wins on wire questions**, and the golden
fixtures under `protocol/fixtures/` are its executable form: the Rust tests record them from real
runs (`frames.json`, `turns/*.json`, `rest/*.json`) and the TS tests replay them; regenerate
deliberately with `UPDATE_PROTOCOL_FIXTURES=1 cargo test` and review the diff. `docs/DESIGN.md`
records the architecture, the port contracts, the invariants, and the naming ledger —
significant names get a ledger entry (choice + rejected alternatives + rationale). A breaking release
has its page for hosts, `docs/MIGRATING-<version>.md`.

## Commands

- `cargo test --workspace --all-features` — whole workspace. The Postgres tests **skip silently**
  without `DRAWBOY_TEST_DATABASE_URL`, and hard-refuse any database whose name doesn't end in
  `_test` (they drop and recreate the drawboy tables wherever they run). Local: `docker compose
  up -d postgres` (127.0.0.1:55435), `CREATE DATABASE drawboy_test OWNER drawboy`, then
  `DRAWBOY_TEST_DATABASE_URL=postgres://drawboy:drawboy@localhost:55435/drawboy_test cargo test
  --workspace --all-features`.
- `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --all-features -- -D
  warnings` — must be clean; toolchain pinned to 1.99.0.
- `pnpm install`; `pnpm -r typecheck`; `pnpm lint:check` / `pnpm lint` (autofix);
  `pnpm lint:css:check`; `pnpm test` (vitest, repo root); `pnpm -r build` (tsdown → dist).
- Example host: `cargo run -p drawboy-minimal-host` (127.0.0.1:8930) +
  `pnpm --filter drawboy-minimal-host-app dev` (localhost:5330; Vite binds IPv6 — use
  `localhost`, not `127.0.0.1`). Fully offline: the model is a rule-driven mock.
- Playground (the dev verification bench — see DESIGN.md §9): `cargo run -p
  drawboy-playground-host` (127.0.0.1:8940) + `pnpm --filter drawboy-playground-app dev`
  (localhost:5340). Offline by default (mock-director scenario library covering every protocol
  state; two models offered, so the model picker has a choice); `DRAWBOY_*` env switches to a
  real provider, `DRAWBOY_PLAYGROUND_DATABASE_URL` (name
  must end `_test`) switches to the Postgres stores + NOTIFY relay. Its Devtools switch shows the
  frame log and the view-vs-server parity check.
- Evals: `DRAWBOY_PROVIDER=… DRAWBOY_API_KEY=… cargo run -p drawboy-evals [-- FILTER…]` (`--list`
  names the cases; `DRAWBOY_JUDGE_*` picks another judge). Needs a real key and spends tokens —
  run it after a change to the prompts, tool descriptions, or the summarizer. Its own tests run
  offline under `cargo test`.

## Invariants (do not weaken — see DESIGN.md §6)

- **Record-before-execute**: a mutating tool's intent is durably checkpointed (through the
  `TurnJournal`) before it runs; an unrecordable checkpoint stops the turn before the side effect.
  Every checkpoint is whole (a call not run yet carries a not-executed placeholder). `Tool::effect`
  is required — never default a tool to read-only.
- **Abort-commit**: every turn exit commits the user message, every completed round, the partial
  round (its cause recorded structurally), and a result for every call.
- **Fenced leases**: one turn per session across replicas — stable owner token, heartbeat at
  `LeaseConfig::renew_every` under `AbortOnDrop`, claim-is-read, single fenced commit before the
  terminal frame, background commit replay to the lease horizon, shutdown drains the turns.
- **Approval re-arms the lease** before the approved tool executes; a denial is final and
  wire-distinct (`tool_output_denied`, a structural outcome — never substring scans), recorded with
  the words it carries before anything follows it. A changed call is a new call on a new card.
- **Append-only transcript**: compaction appends a fold record and moves a watermark, never
  rewrites history; the transcript format is drawboy's own and versioned — never persist a
  dependency's types.
- **One `UiMessage` shape, two sources**: the session detail's derivation and the client reducer
  must agree — the engine tests' parity oracle and the recorded turn fixtures pin it; change both
  sides together.
- **Owner scoping**: every chat-side store call takes the request's `Principal`; another owner's
  session is indistinguishable from a missing one.

## Conventions

- **Frontend stack is IDENTICAL to the sibling repos** (inkstone/abacus/nodeloom/canon —
  DESIGN.md §7 is the table): pnpm 11.10.0, Node ≥ 24, TS ^6.0.3, canon configs
  (`@coldsmirk/eslint-config` sealed — no rule overrides; `-- reason`-annotated
  `eslint-disable` is the only escape), tsdown + root `tsdown.base.ts`, vitest at the root,
  `@coldsmirk/tsconfig/react` extends. Do not introduce tools the siblings don't use. Keep every
  `@mantine/*` package on one version.
- **Rust**: edition 2024, workspace.dependencies with member opt-in, `cargo fmt`/`clippy`
  clean. sqlx (never an ORM) in drawboy-postgres; rig is the transport only and never appears in
  the core's public API — hosts never import rig.
- **Commits**: single-line Conventional Commits (commitlint via canon; subject lowercase, ≤100
  chars, no body/footer).
- **Language**: code/comments/commits English. The core's model-facing strings are always
  English. The server says no word to a user: it answers codes, and the words are the view's
  (`AssistantLocale` in React, English by default, with a shipped zh-CN pack). The zh-CN pack is
  formal written Chinese: 您 where the reader is addressed, full-width punctuation, no dash (——)
  joining clauses, and no separator a component spells itself — what a locale would punctuate
  lives in the locale.
- **Styling**: plain CSS on `--drawboy-*` custom properties with Mantine-token fallbacks; no
  Tailwind in the packages. All scrolling through Mantine `ScrollArea` (the panel foot's
  last-resort overflow is the one documented exception). A scheme-dependent fallback is a second
  rule under `:where([data-mantine-color-scheme="dark"])`, never `light-dark()`: Lightning CSS
  (Vite 8's default) lowers it into variables Mantine never defines, and the value vanishes.

## Gotchas

- `crates/drawboy/src/models-dev.json` + `model-context-windows.json` are embedded snapshots
  regenerated by `scripts/update-models-dev.js` / `update-model-context.js` — never hand-edit.
- The mock provider (`drawboy::mock`, feature `mock-provider`) is the e2e harness, the example's
  offline model, and the playground's director — keep it speaking the DeepSeek chat-completions
  dialect exactly (finish reasons, usage with DeepSeek's cache split): the over-the-wire suite
  drives rig's real DeepSeek wire against it. The engine's own tests script rounds in drawboy's
  terms instead (`transport::scripted`), so they never depend on rig's test doubles.
- A provider is one of rig's wires behind `Transport::connect` (rig-core 0.44: a wire on the
  host's `SharedHttpClient`, handed to rig as its `HttpClientExt` by `http_client::rig`); rig
  adapts each request's history to its target wire itself, so drawboy decides only which rounds
  replay natively. Its pre-1.0 releases restructure freely — read its changelog before moving the
  pin.
- Every HTTP call drawboy makes rides the host's `SharedHttpClient`; reqwest is the `reqwest`
  feature's default client alone. The workspace takes `drawboy` and `drawboy-host` with default
  features off, so a member that wants reqwest names the feature and the adapters link none.
- `drawboy-host`'s `in-memory` feature ships real fenced-lease semantics without durability —
  fine for demos/tests, never for multi-replica deployments.
- Interaction answers and cancels may land on any replica: resolution is local-first, then the
  `Relay` (durable answers + NOTIFY; listeners resync after every reconnect).
- `drawboy-postgres` migrations are checksummed: never edit a released migration — add one.
- Component tests render under `MantineProvider env="test"` (no transitions, no portals); jsdom
  gets `ResizeObserver` and `document.fonts` stubs from `vitest.setup.ts`, plus a nominal box
  size inside `.drawboy-conversation` — the transcript is virtualized, and with jsdom's zero
  layout it would mount nothing.
- The transcript is virtualized (TanStack Virtual): a message scrolled out of reach unmounts, so
  a reader's choice inside one (an opened line, block, or view) goes through `useViewState`,
  never plain `useState` — and a component rendering several stateful children in one part
  gives each its own `ViewStateScope`. A message whose card waits on the user never unmounts.
