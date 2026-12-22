# drawboy-postgres

The `sqlx` PostgreSQL storage and relay adapter of the [drawboy](https://github.com/coldsmirk/drawboy)
embeddable AI-assistant framework.

`drawboy-postgres` implements every [`drawboy-host`](https://crates.io/crates/drawboy-host) port
on one `sqlx::PgPool` — `PostgresSessionStore`, `PostgresProviderStore`, `PostgresMemoryStore`,
`PostgresUsage`, and `PostgresRelay` (`LISTEN`/`NOTIFY`) — together with checksummed,
advisory-locked schema migrations (`migrate`) embedded in the crate.

## Where it sits among the four crates

| crate | role |
| --- | --- |
| [`drawboy`](https://crates.io/crates/drawboy) | Core turn engine, tools, interactions, transcript, compaction, memory, model catalog, and protocol frames. |
| [`drawboy-host`](https://crates.io/crates/drawboy-host) | Framework-agnostic host runtime, storage ports, fenced turn leases, services, and relay. |
| [`drawboy-axum`](https://crates.io/crates/drawboy-axum) | HTTP adapter exposing `chat_router` and `admin_router` over `drawboy-host`. |
| **`drawboy-postgres`** (this crate) | `sqlx` Postgres implementations of every `drawboy-host` port, versioned migrations, and the `LISTEN`/`NOTIFY` relay. |

## Installation

```toml
[dependencies]
drawboy-host = "0.6.0"
drawboy-postgres = "0.6.0"
```

## Documentation

- API reference: [docs.rs/drawboy-postgres](https://docs.rs/drawboy-postgres)
- Architecture and wire contract: [drawboy repository](https://github.com/coldsmirk/drawboy)

## License

MIT. See [`LICENSE`](LICENSE).
