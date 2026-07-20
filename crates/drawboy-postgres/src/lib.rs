//! sqlx Postgres adapters for the drawboy-axum storage ports.
//!
//! One [`PgPool`] backs four adapters ([`PostgresSessionStore`], [`PostgresProviderStore`],
//! [`PostgresMemoryStore`], [`PostgresRelay`]) plus the listening half of the relay
//! ([`RelayListener`]). Deliberately sqlx, not an ORM: hosts bring their own data layer — this
//! adapter only needs parameterized SQL, the shared database clock, and LISTEN/NOTIFY.
//!
//! Schema: [`bootstrap_schema`] — idempotent additive DDL, run at boot, never a migration tool.

mod ddl;
mod error;
mod memories;
mod providers;
mod relay;
mod sessions;

pub use ddl::bootstrap_schema;
pub use memories::PostgresMemoryStore;
pub use providers::PostgresProviderStore;
pub use relay::{INTERACTION_CHANNEL, PostgresRelay, RelayListener};
pub use sessions::PostgresSessionStore;

pub use sqlx::PgPool;

/// Connect a pool with drawboy's defaults (five connections — the adapters are control-plane
/// traffic, not a data plane). Hosts with their own pool policy construct a [`PgPool`]
/// themselves and hand it to the adapters directly.
pub async fn connect(database_url: &str) -> Result<PgPool, drawboy_axum::StoreError> {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(database_url)
        .await
        .map_err(error::store_error)
}
