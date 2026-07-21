# AGENTS.md

## Project overview

drawboy is an embeddable AI-assistant framework extracted from heddle's production assistant.
One repo, two workspaces:

- **Rust** (Cargo workspace at the root): `crates/drawboy` (the orchestration core — rig 0.38
  agent loop, tools/interactions, history/compaction/memory, protocol frames; no axum, no
  database), `crates/drawboy-axum` (storage port traits + the fenced turn lifecycle + the REST/
  SSE routers), `crates/drawboy-postgres` (sqlx adapters + NOTIFY relay),
  `examples/minimal-host` (the offline demo host).
- **TypeScript** (pnpm workspace): `packages/core` (`@coldsmirk/drawboy-core` — protocol types,
  SSE parser, UiMessage reducer, `createAssistantClient`), `packages/react`
  (`@coldsmirk/drawboy-react` — Mantine 9 components), `examples/minimal-host/app` (the demo
  UI).

`docs/PROTOCOL.md` is the wire contract — **it wins on wire questions**, and the golden
fixtures under `protocol/fixtures/` are its executable form (Rust writes/verifies, TS parses;
regenerate deliberately with `UPDATE_PROTOCOL_FIXTURES=1`). `docs/DESIGN.md` records the
architecture, the port contracts, and the naming ledger — significant names get a ledger entry
(choice + rejected alternatives + rationale), and heddle names survive wherever the general
concept is unchanged.

## Commands

- `cargo test` — whole-workspace. The Postgres port tests **skip silently** without
  `DRAWBOY_TEST_DATABASE_URL`, and hard-refuse any database whose name doesn't end in `_test`
  (the suite truncates the drawboy tables wherever it runs). Local: `docker compose up -d
  postgres` (port 55435), `CREATE DATABASE drawboy_test OWNER drawboy`, then
  `DRAWBOY_TEST_DATABASE_URL=postgres://drawboy:drawboy@localhost:55435/drawboy_test cargo test`.
- `cargo fmt` / `cargo clippy` — must be clean; toolchain pinned to 1.96.0.
- `pnpm install`; `pnpm -r typecheck`; `pnpm lint:check` / `pnpm lint` (autofix);
  `pnpm lint:css:check`; `pnpm test` (vitest, repo root); `pnpm -r build` (tsdown → dist).
- Example host: `cargo run -p drawboy-minimal-host` (127.0.0.1:8930) +
  `pnpm --filter drawboy-minimal-host-app dev` (localhost:5330; Vite binds IPv6 — use
  `localhost`, not `127.0.0.1`). Fully offline: the model is a rule-driven mock.
- Playground (the dev verification bench — see DESIGN.md §9): `cargo run -p
  drawboy-playground-host` (127.0.0.1:8940) + `pnpm --filter drawboy-playground-app dev`
  (localhost:5340). Offline by default (mock-director scenario library covering every protocol
  state); `DRAWBOY_*` env switches to a real provider, `DRAWBOY_PLAYGROUND_DATABASE_URL` (name
  must end `_test`) switches to the Postgres stores + NOTIFY relay.

## Invariants (do not weaken — see DESIGN.md §6)

- **Record-before-execute**: a mutating tool's pending call is durably checkpointed before it
  runs; an unpersistable checkpoint aborts the turn before the side effect.
- **Abort-commit**: every turn exit appends the user message + completed rounds + streamed
  reasoning and text (interruption-marked); executed side effects never vanish from the
  transcript.
- **Fenced leases**: one turn per session across replicas — stable owner token, heartbeat at
  lease/3 under `AbortOnDrop`, claim-is-read, single-exit atomic complete before the terminal
  frame, background commit replay to the lease horizon.
- **Approval re-arms the lease** before the wrapped tool executes; a denial is final and wire-
  distinct (`tool_output_denied`, judged by the `denied` key — never substring scans).
- **Append-only transcript**: compaction moves a watermark, never rewrites history; the model
  reads the assembled view (memo + pruned tail).
- **One `UiMessage` shape, two sources**: the session detail's derivation and the client
  reducer must agree — the `turn.json` fixture pins it; change both sides together.

## Conventions

- **Frontend stack is IDENTICAL to the sibling repos** (inkstone/abacus/nodeloom/canon —
  DESIGN.md §7 is the table): pnpm 11.10.0, Node ≥ 24, TS ^6.0.3, canon configs
  (`@coldsmirk/eslint-config` sealed — no rule overrides; `-- reason`-annotated
  `eslint-disable` is the only escape), tsdown + root `tsdown.base.ts`, vitest at the root,
  `@coldsmirk/tsconfig/react` extends. Do not introduce tools the siblings don't use.
- **Rust**: edition 2024, workspace.dependencies with member opt-in, `cargo fmt`/`clippy`
  clean. sqlx (never an ORM) in drawboy-postgres; rig is pinned at 0.38 and re-exported by the
  core — hosts never import rig.
- **Commits**: single-line Conventional Commits (commitlint via canon; subject lowercase, ≤100
  chars, no body/footer).
- **Language**: code/comments/commits English. The core's model-facing strings are always
  English; user-facing strings flow through `Lexicon` (Rust) / `AssistantLocale` (React) with
  English defaults and a shipped zh-CN pack. The lexicon's persisted markers
  (interruption/compaction) are deployment-stable — never change them on a live deployment.
- **Styling**: plain CSS on `--drawboy-*` custom properties with Mantine-token fallbacks; no
  Tailwind in the packages. All scrolling through Mantine `ScrollArea`.

## Gotchas

- `crates/drawboy/src/models-dev.json` + `model-context-windows.json` are embedded snapshots
  regenerated by `scripts/update-models-dev.js` / `update-model-context.js` — never hand-edit.
- The mock provider (`drawboy::mock`, feature `mock-provider`) is both the e2e harness and the
  example's offline model — keep it speaking the DeepSeek chat-completions dialect exactly
  (usage chunks need the cache-split fields or rig drops the whole chunk).
- `drawboy-axum`'s `in-memory` feature ships real fenced-lease semantics without durability —
  fine for demos/tests, never for multi-replica deployments.
- Interaction answers may land on any replica: resolution is local-first, then
  `InteractionRelay::broadcast`; delivery is best-effort and idempotent by design.
