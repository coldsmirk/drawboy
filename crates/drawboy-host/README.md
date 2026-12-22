# drawboy-host

The framework-agnostic host runtime of the [drawboy](https://github.com/coldsmirk/drawboy)
embeddable AI-assistant framework.

`drawboy-host` owns everything between an authenticated request and the [`drawboy`](https://crates.io/crates/drawboy)
turn engine: the storage port traits (`store`), the `Host` seam (`prepare` decides what each turn runs
with, or refuses it), `Principal`, `Models` (one named in code, or an operator's), the fenced
multi-replica turn lifecycle (`Assistant::start_turn`), session reads and cancellation,
`ProviderService` (configuration, probes, offered models), `MemoryService` (`remember` /
`forget_memory`), and the cross-replica `Relay`.

## Where it sits among the four crates

| crate | role |
| --- | --- |
| [`drawboy`](https://crates.io/crates/drawboy) | Core turn engine, tools, interactions, transcript, compaction, memory, model catalog, and protocol frames. |
| **`drawboy-host`** (this crate) | Framework-agnostic host runtime, storage ports, fenced turn leases, services, and relay. |
| [`drawboy-axum`](https://crates.io/crates/drawboy-axum) | HTTP adapter exposing `chat_router` and `admin_router` over `drawboy-host`. |
| [`drawboy-postgres`](https://crates.io/crates/drawboy-postgres) | `sqlx` Postgres implementations of every `drawboy-host` port, versioned migrations, and the `LISTEN`/`NOTIFY` relay. |

## Installation

```toml
[dependencies]
drawboy-host = "0.6.1"
```

## Features

- `reqwest` (on by default) — `Assistant::builder`, whose provider calls ride a `reqwest` client. A
  host with an HTTP stack of its own turns it off and calls `Assistant::builder_with_http_client`.
- `in-memory` (off by default) — exposes `drawboy_host::in_memory`, single-process in-memory store
  implementations with fenced-lease semantics for tests and demos.
- `conformance` (off by default, implies `in-memory`) — exposes `drawboy_host::conformance`, the
  port conformance suite for verifying custom storage adapters.

## Documentation

- API reference: [docs.rs/drawboy-host](https://docs.rs/drawboy-host)
- Architecture and wire contract: [drawboy repository](https://github.com/coldsmirk/drawboy)

## License

MIT. See [`LICENSE`](LICENSE).
