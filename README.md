# drawboy

The weaver's assistant, extracted: an embeddable AI-assistant framework — the production
assistant core of the [heddle](https://github.com/coldsmirk/heddle) integration platform,
generalized so any host can mount it. The host owns the domain (tools, prompt, storage,
approval policy); drawboy owns the conversation (the rig-based multi-provider agent loop, the
record-before-execute audit invariant, fenced turn leases, approval/question cards, history
compaction, durable memory, the SSE protocol, and a Mantine chat UI).

## Artifacts

| artifact | what it is |
| --- | --- |
| [`drawboy`](crates/drawboy) | The orchestration core: `run_turn`, `Tool`/`ToolSet`, deferred tool groups, interactions, history/compaction/memory, the model-intelligence stack, protocol frames. No axum, no database. |
| [`drawboy-axum`](crates/drawboy-axum) | The host kit: storage **port traits**, the fenced turn lifecycle, and the full REST + SSE router (chat, sessions, interactions, provider config, memory). |
| [`drawboy-postgres`](crates/drawboy-postgres) | sqlx implementations of the ports, idempotent DDL bootstrap, and the NOTIFY cross-replica interaction relay. |
| [`@coldsmirk/drawboy-core`](packages/core) | Framework-free client: protocol types, SSE parsing, the `UiMessage` reducer, and `createAssistantClient(adapters)` with full send-outcome reconciliation. |
| [`@coldsmirk/drawboy-react`](packages/react) | Mantine 9 compound components + the formed `<AssistantPanel>`/`<AssistantDrawer>`, `--drawboy-*` theming, English + zh-CN locales. |

`docs/PROTOCOL.md` is the versioned wire contract (golden fixtures under `protocol/fixtures/`
pin it on both sides); `docs/DESIGN.md` is the architecture record and naming ledger.

## Quickstart (the offline example)

The example host runs a complete assistant with **no API key and no database** — a rule-driven
mock provider stands in for the model:

```bash
cargo run -p drawboy-minimal-host                # API on 127.0.0.1:8930
pnpm install
pnpm --filter drawboy-minimal-host-app dev       # UI on http://localhost:5330
```

Try: 「现在有哪些笔记？」 (a read tool), 「保存一条笔记：买牛奶」 (an approval card — deny it
too), 「帮我决定笔记的整理方式」 (an `ask_question` card).

## Embedding

```rust
let assistant = Assistant::builder(MyHost)          // impl drawboy_axum::Host
    .sessions(PostgresSessionStore::new(pool.clone()))
    .providers(PostgresProviderStore::new(pool.clone()))
    .memories(PostgresMemoryStore::new(pool.clone()))
    .relay(PostgresRelay::new(pool.clone()))        // NullRelay is the single-replica default
    .build();
RelayListener::new(pool, assistant.interaction_broker()).spawn();
app = app.nest("/v1/assistant", assistant.router()); // auth = your middleware
```

```tsx
const client = createAssistantClient({ transport: (path, init) => fetch(`/v1/assistant${path}`, …) });
<AssistantProvider client={client} locale={locales.zhCN}>
  <AssistantPanel />
</AssistantProvider>
```

## Commands

- `cargo test` — workspace tests (the Postgres suite skips without
  `DRAWBOY_TEST_DATABASE_URL`; it refuses databases not ending in `_test` — `docker compose up
  -d postgres` then `CREATE DATABASE drawboy_test OWNER drawboy` on port 55435).
- `cargo fmt --check` / `cargo clippy` — pinned toolchain 1.96.0.
- `pnpm -r typecheck` / `pnpm lint:check` / `pnpm lint:css:check` / `pnpm test` /
  `pnpm -r build` — Node ≥ 24, pnpm 11.10.0.
- `UPDATE_PROTOCOL_FIXTURES=1 cargo test -p drawboy --test protocol_fixtures` — regenerate the
  golden fixtures after a deliberate protocol change.

## License

MIT.
