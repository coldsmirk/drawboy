# drawboy

The turn engine and wire protocol of the [drawboy](https://github.com/coldsmirk/drawboy)
embeddable AI-assistant framework.

`drawboy` owns everything between "a user message arrived" and "the turn's frames were emitted and
its transcript entries are ready to commit": the tool loop (`run_turn`), `Tool` and `ToolSet`,
approval and question interactions, the versioned transcript with provider-aware replay, context
compaction, durable memory documents, the model-knowledge stack, and the `Frame` / `UiMessage`
protocol types. `rig-core` serves only as the provider transport (`Transport`): no `rig` type
crosses this crate's public API, and none is persisted.

## Where it sits among the four crates

| crate | role |
| --- | --- |
| **`drawboy`** (this crate) | Core turn engine, tools, interactions, transcript, compaction, memory, model catalog, and protocol frames — no web framework, no database. |
| [`drawboy-host`](https://crates.io/crates/drawboy-host) | Framework-agnostic host runtime: storage ports, `Host`, `Principal`, fenced turn leases, provider/memory services, and cross-replica relay. |
| [`drawboy-axum`](https://crates.io/crates/drawboy-axum) | HTTP adapter exposing `chat_router` and `admin_router` over `drawboy-host`. |
| [`drawboy-postgres`](https://crates.io/crates/drawboy-postgres) | `sqlx` Postgres implementations of every `drawboy-host` port, versioned migrations, and the `LISTEN`/`NOTIFY` relay. |

## Installation

```toml
[dependencies]
drawboy = "0.7.0"
```

## Features

- `reqwest` (on by default) — `SharedHttpClient::reqwest`, for a host that brings no HTTP client.
- `mock-provider` (off by default) — exposes `drawboy::mock`, an in-process OpenAI-compatible mock
  provider over `axum` for offline development and end-to-end tests.

## Documentation

- API reference: [docs.rs/drawboy](https://docs.rs/drawboy)
- Architecture and wire contract: [drawboy repository](https://github.com/coldsmirk/drawboy)

## License

MIT. See [`LICENSE`](LICENSE).
