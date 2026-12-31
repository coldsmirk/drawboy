# drawboy

The weaver's assistant: an embeddable AI-assistant framework any application can mount. The host owns
the domain (tools, prompt, storage, authentication); drawboy owns the conversation (the multi-provider tool loop, the
record-before-execute audit invariant, fenced turn leases, approval and question cards, context
compaction, durable memory, the SSE protocol, and a Mantine chat UI).

## Artifacts

| artifact | what it is |
| --- | --- |
| [`drawboy`](crates/drawboy) | The core: the turn engine that owns the tool loop (rig-core is only the provider transport), `Tool` / `ToolSet`, interactions, the versioned transcript and provider-aware replay, compaction, memory, the model-knowledge stack, protocol frames. No web framework, no database. Providers: DeepSeek, OpenAI, Anthropic, MiniMax, Z.ai, Ollama, and any OpenAI-compatible server at an endpoint the operator names (vLLM, SGLang, Xinference, a gateway, a vendor's compatible API). |
| [`drawboy-host`](crates/drawboy-host) | The framework-agnostic runtime: storage ports, the `Host` seam, `Principal`, the fenced turn lifecycle, provider and memory services, the cross-replica relay — plus in-memory stores and a port conformance suite. |
| [`drawboy-axum`](crates/drawboy-axum) | The HTTP adapter: `chat_router` (turns, sessions, cancels, cards, status) and `admin_router` (providers, memory). |
| [`drawboy-postgres`](crates/drawboy-postgres) | sqlx implementations of every port, versioned migrations, and the LISTEN/NOTIFY relay. |
| [`@coldsmirk/drawboy-core`](packages/core) | The client without a framework: the wire's types, the reducer from frames to messages, `createAssistantClient` (one view: its turn, its draft, its queue, the card that waits) and `createAdminClient`. |
| [`@coldsmirk/drawboy-react`](packages/react) | The React provider and hooks, what a host says of its tools, and the words in English and Chinese, needing no component library; under `/mantine`, a Mantine 9 kit: the formed `<AssistantPanel>` / `<AssistantDrawer>`, every part they are made of, and `<AssistantDevtools>`. |
| [`drawboy-evals`](evals) | Behavioral evals (not published): real model turns through the engine, graded by what the model did and by a judge model. |

[`docs/PROTOCOL.md`](docs/PROTOCOL.md) is the versioned wire contract (golden fixtures recorded
from real runs pin it on both sides); [`docs/DESIGN.md`](docs/DESIGN.md) is the architecture
record, the invariants, and the naming ledger.

## Quickstart (the offline example)

The example host runs a complete assistant with **no API key and no database** — a rule-driven
mock provider stands in for the model:

```bash
cargo run -p drawboy-minimal-host                # API on 127.0.0.1:8930
pnpm install
pnpm --filter drawboy-minimal-host-app dev       # UI on http://localhost:5330
```

Try "What notes are there?" (a tool that reads), "Save a note: buy milk" (an approval card: approve it,
deny it, or type what you want instead) and "Help me decide how to sort my notes" (a question card).

## Installing

Rust crates on [crates.io](https://crates.io):

```toml
[dependencies]
drawboy = "0.8.0"
drawboy-host = "0.8.0"
drawboy-axum = "0.8.0"
drawboy-postgres = "0.8.0"
```

Pick only the layers your host needs — `drawboy` alone for the engine, `drawboy-host` for a custom
web framework or store, or all four for an `axum` + PostgreSQL host.

TypeScript packages on [npm](https://www.npmjs.com):

```bash
pnpm add @coldsmirk/drawboy-core @coldsmirk/drawboy-react
pnpm add @mantine/core @mantine/hooks @mantine/code-highlight  # for the kit under /mantine
```

## Embedding

```rust
let pool = drawboy_postgres::connect(&database_url).await?;
drawboy_postgres::migrate(&pool).await?;                // versioned; safe on every replica

let assistant = Assistant::builder(
    MyHost { quotas },                                  // below
    PostgresSessionStore::new(pool.clone()),
    // An operator manages the models; or name one here: ModelConfig::new(kind, key, model).
    Models::managed(PostgresProviderStore::new(pool.clone())),
)
.memory(PostgresMemoryStore::new(pool.clone()))         // left out: it keeps no memory
.relay(PostgresRelay::new(pool.clone()))                // left out: a single replica
.usage(PostgresUsage::new(pool))
.build();

// Your user middleware puts a drawboy_host::Principal on each chat request — and, where your
// host needs more of what it established (the sign-in, the tenant), a
// drawboy_host::HostContext beside it; your operator check guards the admin router.
let app = Router::new()
    .nest("/assistant", drawboy_axum::chat_router(assistant.clone()).layer(user_auth))
    .nest("/assistant/admin", drawboy_axum::admin_router(assistant.clone()).layer(operator_auth));

// On shutdown: stop taking turns and let the running ones commit *before* waiting for the
// connections to drain — a turn parked on a card holds its stream open until it ends.
axum::serve(listener, app)
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        assistant.shutdown(Duration::from_secs(10)).await;
    })
    .await?;
```

The host decides what each turn runs with — or that it may not run:

```rust
#[async_trait]
impl Host for MyHost {
    async fn prepare(&self, turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        if self.quotas.left(turn.principal()).await? == 0 {     // an error of yours: 503, and logged
            return Err(HostRefusal::too_many_requests("quota_spent", "Today's quota is used up."));
        }
        // RenameFile declares that it changes something, so each call of it asks the user first.
        let tools = ToolSet::new().tool(ListFiles).tool(RenameFile);
        Ok(TurnSetup::new("You help people keep their files in order.").with_tools(tools))
    }
}
```

What a host writes is tested by itself, with no server and no model: a tool is called with a
`ToolContext::detached`, `prepare` is asked with a `TurnContext::new` — given the memory tools,
`.with_memory_tools(MemoryTools::detached())`, where the assistant keeps memory — and what it set up is
read back, which calls ask among it. [`examples/minimal-host`](examples/minimal-host/src/main.rs) ends with the
three.

Whoever reads a conversation reads all of it: every tool's arguments and answers and the model's
reasoning reach their browser, whatever the page draws. So the person a turn acts for must be
trusted with everything its tools read. A tool may give its view something else than the model reads
(`ToolOutput::with_display`): that keeps one answer from the reader, not the rest.

```tsx
const client = createAssistantClient({ transport: (path, init) => fetch(`/assistant${path}`, …) });

<AssistantProvider client={client} tools={{ save_note: { label: "Save note" } }}>
  <AssistantPanel />
</AssistantProvider>
```

How each tool's calls are drawn, and whether they are, is the host's to say; so is what it is drawn
with. [`packages/react`](packages/react) shows both.

The active provider's model is the default; operators may offer users more beside it
(`PUT /assistant/admin/config/offered`, or `ProviderService::offer` from host code), and
the panel's model control becomes a menu users pick from — prompts, tools, and keys stay the
deployment's.

## What is not here

So that nobody has to find out. The providers are a chosen set: no Gemini, Azure or Bedrock, and no
transport of a host's own. Images are the only files a message carries, and all a tool gives beside its
value. No MCP server is a tool by itself: a host makes tools of one. The calls of a round run one at a
time. An input is approved as it was shown, never edited: a changed call is a new call. A card asks for
an approval or asks questions, never a form of the host's. And a card does not outlive its page: a turn
waits on it, and ends when the client leaves.

## Commands

- `cargo test --workspace --all-features` — the Postgres suite skips without
  `DRAWBOY_TEST_DATABASE_URL` and refuses databases not ending in `_test` (`docker compose up -d
  postgres`, then `CREATE DATABASE drawboy_test OWNER drawboy` on 127.0.0.1:55435).
- `cargo fmt --all --check` / `cargo clippy --workspace --all-targets --all-features -- -D
  warnings` — pinned toolchain 1.99.0.
- `pnpm -r typecheck` / `pnpm lint:check` / `pnpm lint:css:check` / `pnpm test` /
  `pnpm -r build` — Node ≥ 24, pnpm 11.10.0.
- `UPDATE_PROTOCOL_FIXTURES=1 cargo test --workspace --all-features` — re-record the golden
  fixtures after a deliberate protocol change (review the diff).
- `DRAWBOY_PROVIDER=… DRAWBOY_API_KEY=… cargo run -p drawboy-evals [-- FILTER…]` — the
  behavioral evals against a real model (`DRAWBOY_MODEL` optional; `DRAWBOY_JUDGE_*` grades with
  another; `-- --list` names the cases). Each case runs a turn the way a host does — cards
  answered as the case says — and passes when the calls the model made check out and the judge
  finds its reply (or a fold's memo) meets the criterion. The harness's own tests run offline in
  `cargo test`.

## License

MIT.
