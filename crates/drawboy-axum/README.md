# drawboy-axum

The `axum` HTTP adapter of the [drawboy](https://github.com/coldsmirk/drawboy) embeddable
AI-assistant framework.

`drawboy-axum` exposes the drawboy REST and SSE protocol over [`drawboy-host`](https://crates.io/crates/drawboy-host)
as two routers that a host mounts behind its own authentication and authorization middleware:

- `chat_router` — SSE turns, sessions, cancels, interaction answers, and status for the
  `Principal` attached to each request, with the `HostContext` the host attached beside it
  handed to its hooks.
- `admin_router` — for operators: the providers and the models offered to users, where the assistant's
  models are an operator's to manage, and durable memory, where it keeps one.

Every response stamps the `x-drawboy-protocol` version header and formats errors uniformly; a host's own
refusal of a turn goes out in its own code and words.

## Where it sits among the four crates

| crate | role |
| --- | --- |
| [`drawboy`](https://crates.io/crates/drawboy) | Core turn engine, tools, interactions, transcript, compaction, memory, model catalog, and protocol frames. |
| [`drawboy-host`](https://crates.io/crates/drawboy-host) | Framework-agnostic host runtime, storage ports, fenced turn leases, services, and relay. |
| **`drawboy-axum`** (this crate) | HTTP adapter exposing `chat_router` and `admin_router` over `drawboy-host`. |
| [`drawboy-postgres`](https://crates.io/crates/drawboy-postgres) | `sqlx` Postgres implementations of every `drawboy-host` port, versioned migrations, and the `LISTEN`/`NOTIFY` relay. |

## Installation

```toml
[dependencies]
drawboy-axum = "0.6.1"
drawboy-host = "0.6.1"
```

## Documentation

- API reference: [docs.rs/drawboy-axum](https://docs.rs/drawboy-axum)
- Architecture and wire contract: [drawboy repository](https://github.com/coldsmirk/drawboy)

## License

MIT. See [`LICENSE`](LICENSE).
