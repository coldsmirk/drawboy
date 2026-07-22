//! The idempotent schema bootstrap: `CREATE TABLE IF NOT EXISTS`-style DDL, deliberately not a
//! migration tool (additive statements only — never a destructive one). Serialized under an
//! advisory lock so concurrent replicas booting together cannot interleave DDL.
//!
//! Every table is `drawboy_`-prefixed: the library must not squat generic names in a host's
//! schema.

use sqlx::PgPool;

use crate::error::store_error;
use drawboy_axum::StoreError;

/// The advisory-lock key serializing the bootstrap (arbitrary but stable; the string it hashes
/// is namespaced to this crate).
const BOOTSTRAP_LOCK: (i32, &str) = (0x6472_6177, "drawboy:bootstrap");

const STATEMENTS: &[&str] = &[
    // Conversations. `history` is the append-only transcript in provider message format; the
    // model's request context is assembled per turn as `summary` (the compaction memo) plus the
    // transcript from `summary_upto` on. The turn lease that keeps one turn per session across
    // replicas is `turn_token` (the running turn's stable owner fence) + `locked_until` (its
    // self-expiring deadline — no reaper needed).
    // Resource ids are opaque strings (PROTOCOL.md §2 id conventions — the kit mints
    // UUID-formatted ones, clients may mint their own shapes), so id columns are TEXT; the
    // fencing turn_token never leaves the server and stays a native UUID.
    r#"CREATE TABLE IF NOT EXISTS drawboy_sessions (
        id                 TEXT PRIMARY KEY,
        title              TEXT NOT NULL,
        history            JSONB NOT NULL DEFAULT '[]',
        turn_token         UUID,
        locked_until       TIMESTAMPTZ,
        turn_message_id    TEXT,
        last_message_id    TEXT,
        context_tokens     BIGINT,
        summary            TEXT,
        summary_upto       BIGINT NOT NULL DEFAULT 0,
        active_tool_groups JSONB NOT NULL DEFAULT '[]',
        created_at         TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
        updated_at         TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
    )"#,
    // One row per configured LLM provider — several can hold credentials at once; the settings
    // pointer picks which one answers. `api_key` is stored as entered and never returned by the
    // API. Empty `model`/`base_url` mean "provider default".
    r#"CREATE TABLE IF NOT EXISTS drawboy_providers (
        provider       TEXT PRIMARY KEY,
        api_key        TEXT NOT NULL DEFAULT '',
        model          TEXT NOT NULL DEFAULT '',
        base_url       TEXT NOT NULL DEFAULT '',
        context_window INT,
        vision         BOOLEAN NOT NULL DEFAULT false,
        created_at     TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
        updated_at     TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
    )"#,
    // The assistant's own scalar state, one JSONB value per key: `enabled`, `active_provider`,
    // `memory_policy`. A KV table underneath two ports (ProviderStore's state, MemoryStore's
    // policy) — a storage choice invisible above them.
    r#"CREATE TABLE IF NOT EXISTS drawboy_settings (
        key        TEXT PRIMARY KEY,
        value      JSONB NOT NULL,
        updated_at TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
    )"#,
    // Durable cross-session memory entries. Policy (caps, entry length, injection budget) lives
    // in `drawboy_settings`; this table stores only the entries.
    r#"CREATE TABLE IF NOT EXISTS drawboy_memories (
        id             TEXT PRIMARY KEY,
        scope          TEXT NOT NULL,
        scope_key      TEXT,
        kind           TEXT NOT NULL,
        content        TEXT NOT NULL,
        source_session TEXT,
        disabled       BOOLEAN NOT NULL DEFAULT false,
        created_at     TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP,
        updated_at     TIMESTAMPTZ NOT NULL DEFAULT CURRENT_TIMESTAMP
    )"#,
    // Every turn reads one platform bucket plus one scoped bucket.
    r#"CREATE INDEX IF NOT EXISTS ix_drawboy_memories_scope ON drawboy_memories(scope, scope_key)"#,
    // Scope ↔ scope_key must agree: a platform entry carries no key, a scoped entry names one.
    // The application layer already enforces this on every write; the CHECK sinks the invariant
    // into the database so a stray row can never exist and the injection buckets stay coherent.
    r#"DO $$
    BEGIN
        IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'drawboy_memories_scope_agrees') THEN
            ALTER TABLE drawboy_memories ADD CONSTRAINT drawboy_memories_scope_agrees
                CHECK ((scope = 'platform' AND scope_key IS NULL)
                    OR (scope = 'scoped' AND scope_key IS NOT NULL));
        END IF;
    END $$"#,
];

/// Create (or additively extend) the drawboy schema. Idempotent and advisory-lock serialized —
/// safe to run on every boot of every replica.
pub async fn bootstrap_schema(pool: &PgPool) -> Result<(), StoreError> {
    let mut connection = pool.acquire().await.map_err(store_error)?;
    sqlx::query("SELECT pg_advisory_lock($1, hashtext($2))")
        .bind(BOOTSTRAP_LOCK.0)
        .bind(BOOTSTRAP_LOCK.1)
        .execute(&mut *connection)
        .await
        .map_err(store_error)?;
    let mut outcome = Ok(());
    for statement in STATEMENTS {
        if let Err(error) = sqlx::query(statement).execute(&mut *connection).await {
            outcome = Err(store_error(error));
            break;
        }
    }
    // Unlock on the same connection whatever happened; dropping the connection would release
    // it too, but explicit is kinder to poolers.
    let _ = sqlx::query("SELECT pg_advisory_unlock($1, hashtext($2))")
        .bind(BOOTSTRAP_LOCK.0)
        .bind(BOOTSTRAP_LOCK.1)
        .execute(&mut *connection)
        .await;
    outcome
}
