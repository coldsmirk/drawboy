//! drawboy's schema migrations: an ordered list applied once each, recorded in
//! `drawboy_schema_migrations` with a checksum of what was applied. Every replica may run
//! [`migrate`] at boot: an advisory lock serializes them, and each migration applies in its own
//! transaction. A migration changed after it was applied, or one the database has and this build
//! does not, refuses the boot — the schema and the code must agree.

use sqlx::{Connection, PgPool};

use crate::error::store_error;
use drawboy_host::store::StoreError;

/// The advisory lock serializing migrations across replicas (stable; namespaced to this crate).
const LOCK: (i32, &str) = (0x6472_6177, "drawboy:migrations");

struct Migration {
    version: i32,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial schema",
        sql: include_str!("migrations/0001_initial.sql"),
    },
    Migration {
        version: 2,
        name: "offered models",
        sql: include_str!("migrations/0002_offered_models.sql"),
    },
    Migration {
        version: 3,
        name: "parked cards and measured facts",
        sql: include_str!("migrations/0003_parked_cards_and_measured_facts.sql"),
    },
    Migration {
        version: 4,
        name: "whole cards and untitled sessions",
        sql: include_str!("migrations/0004_whole_cards_and_untitled_sessions.sql"),
    },
    Migration {
        version: 5,
        name: "providers by id",
        sql: include_str!("migrations/0005_providers_by_id.sql"),
    },
    Migration {
        version: 6,
        name: "global memory",
        sql: include_str!("migrations/0006_global_memory.sql"),
    },
];

/// Bring the schema up to date.
pub async fn migrate(pool: &PgPool) -> Result<(), StoreError> {
    let mut connection = pool.acquire().await.map_err(store_error)?;
    sqlx::query("SELECT pg_advisory_lock($1, hashtext($2))")
        .bind(LOCK.0)
        .bind(LOCK.1)
        .execute(&mut *connection)
        .await
        .map_err(store_error)?;
    let outcome = apply(&mut connection).await;
    // Unlock on the same connection whatever happened.
    let unlocked = sqlx::query("SELECT pg_advisory_unlock($1, hashtext($2))")
        .bind(LOCK.0)
        .bind(LOCK.1)
        .execute(&mut *connection)
        .await;
    outcome?;
    unlocked.map_err(store_error)?;
    Ok(())
}

async fn apply(connection: &mut sqlx::PgConnection) -> Result<(), StoreError> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS drawboy_schema_migrations (
            version    INTEGER PRIMARY KEY,
            name       TEXT NOT NULL,
            checksum   TEXT NOT NULL,
            applied_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
    )
    .execute(&mut *connection)
    .await
    .map_err(store_error)?;
    let applied: Vec<(i32, String)> =
        sqlx::query_as("SELECT version, checksum FROM drawboy_schema_migrations ORDER BY version")
            .fetch_all(&mut *connection)
            .await
            .map_err(store_error)?;
    for (version, checksum) in &applied {
        let Some(migration) = MIGRATIONS
            .iter()
            .find(|migration| migration.version == *version)
        else {
            return Err(StoreError::Permanent(format!(
                "the database has drawboy migration {version}, which this build does not know — \
                 it is older than the schema"
            )));
        };
        let (expected,): (String,) = sqlx::query_as("SELECT md5($1)")
            .bind(migration.sql)
            .fetch_one(&mut *connection)
            .await
            .map_err(store_error)?;
        if expected != *checksum {
            return Err(StoreError::Permanent(format!(
                "drawboy migration {version} ({}) changed after it was applied",
                migration.name
            )));
        }
    }
    let latest = applied.last().map_or(0, |(version, _)| *version);
    for migration in MIGRATIONS
        .iter()
        .filter(|migration| migration.version > latest)
    {
        let mut transaction = connection.begin().await.map_err(store_error)?;
        sqlx::raw_sql(migration.sql)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        sqlx::query(
            "INSERT INTO drawboy_schema_migrations (version, name, checksum) VALUES ($1, $2, md5($3))",
        )
        .bind(migration.version)
        .bind(migration.name)
        .bind(migration.sql)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        tracing::info!(
            version = migration.version,
            name = migration.name,
            "applied a drawboy migration"
        );
    }
    Ok(())
}
