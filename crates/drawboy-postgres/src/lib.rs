//! sqlx Postgres adapters for the drawboy-host storage ports.
//!
//! One [`PgPool`] backs every adapter: [`PostgresSessionStore`], [`PostgresProviderStore`],
//! [`PostgresMemoryStore`], [`PostgresUsage`], and [`PostgresRelay`] (whose listener the
//! assistant starts when it is built). Deliberately sqlx, not an ORM — the adapters need
//! parameterized SQL, the shared database clock, and LISTEN/NOTIFY, nothing more.
//!
//! The schema is versioned: run [`migrate`] at boot (every replica may; an advisory lock
//! serializes them).

mod error;
mod memories;
mod migrate;
mod providers;
mod relay;
mod sessions;
mod usage;

pub use memories::PostgresMemoryStore;
pub use migrate::migrate;
pub use providers::PostgresProviderStore;
pub use relay::{ANSWER_CHANNEL, CANCEL_CHANNEL, PostgresRelay};
pub use sessions::PostgresSessionStore;
pub use usage::PostgresUsage;

pub use sqlx::PgPool;

use drawboy_host::store::StoreError;

/// Connect a pool with drawboy's defaults: a small pool — the adapters are control-plane traffic
/// — plus the relay listener's own connection. Hosts with their own pool policy build a
/// [`PgPool`] themselves.
pub async fn connect(database_url: &str) -> Result<PgPool, StoreError> {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect(database_url)
        .await
        .map_err(error::store_error)
}
