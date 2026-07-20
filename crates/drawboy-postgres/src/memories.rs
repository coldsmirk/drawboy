//! The memory port over `drawboy_memories` + the `memory_policy` settings key. The capped
//! insert serializes its bucket under a transaction-scoped advisory lock so two concurrent
//! inserts cannot both pass the count.

use async_trait::async_trait;
use drawboy::MemorySettings;
use drawboy_axum::{InsertOutcome, MemoryRecord, MemoryStore, NewMemory, StoreError};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::store_error;

const POLICY_KEY: &str = "memory_policy";

/// The advisory-lock class for memory-bucket serialization (distinct from the bootstrap lock).
const MEMORY_CAP_LOCK_CLASS: i32 = 0x6472_6d65;

pub struct PostgresMemoryStore {
    pool: PgPool,
}

impl PostgresMemoryStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn record_from(row: &PgRow) -> Result<MemoryRecord, sqlx::Error> {
    Ok(MemoryRecord {
        id: row.try_get("id")?,
        scope: row.try_get("scope")?,
        scope_key: row.try_get("scope_key")?,
        kind: row.try_get("kind")?,
        content: row.try_get("content")?,
        source_session: row.try_get("source_session")?,
        disabled: row.try_get("disabled")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

#[async_trait]
impl MemoryStore for PostgresMemoryStore {
    async fn policy(&self) -> Result<Option<MemorySettings>, StoreError> {
        let value = sqlx::query("SELECT value FROM drawboy_settings WHERE key = $1")
            .bind(POLICY_KEY)
            .fetch_optional(&self.pool)
            .await
            .map_err(store_error)?
            .map(|row| row.get::<Value, _>("value"));
        match value {
            // A stored object that fails to parse is corruption (only the API writes it): log
            // and fall back to defaults rather than breaking every turn.
            Some(value) => Ok(Some(
                serde_json::from_value::<MemorySettings>(value).unwrap_or_else(|error| {
                    tracing::warn!(%error, "stored memory policy failed to parse; using defaults");
                    MemorySettings::default()
                }),
            )),
            None => Ok(None),
        }
    }

    async fn put_policy(&self, policy: &MemorySettings) -> Result<(), StoreError> {
        sqlx::query(
            r#"
            INSERT INTO drawboy_settings (key, value) VALUES ($1, $2)
            ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()
            "#,
        )
        .bind(POLICY_KEY)
        .bind(serde_json::to_value(policy).expect("MemorySettings serializes"))
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    async fn for_turn(&self, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM drawboy_memories
            WHERE NOT disabled
              AND (scope = 'platform' OR (scope = 'scoped' AND scope_key = $1))
            ORDER BY updated_at DESC
            "#,
        )
        .bind(scope_key)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| record_from(row).map_err(store_error))
            .collect()
    }

    async fn list(
        &self,
        scope: Option<&str>,
        scope_key: Option<&str>,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        let rows = sqlx::query(
            r#"
            SELECT * FROM drawboy_memories
            WHERE ($1::text IS NULL OR scope = $1)
              AND ($2::text IS NULL OR scope_key = $2)
            ORDER BY updated_at DESC
            "#,
        )
        .bind(scope)
        .bind(scope_key)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| record_from(row).map_err(store_error))
            .collect()
    }

    async fn get(&self, id: Uuid) -> Result<Option<MemoryRecord>, StoreError> {
        sqlx::query("SELECT * FROM drawboy_memories WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(store_error)?
            .map(|row| record_from(&row).map_err(store_error))
            .transpose()
    }

    async fn insert(&self, entry: NewMemory, cap: u64) -> Result<InsertOutcome, StoreError> {
        let mut txn = self.pool.begin().await.map_err(store_error)?;
        // Serialize the bucket: platform, or scoped:<key>. The lock releases with the
        // transaction (commit or drop).
        let bucket = match &entry.scope_key {
            Some(key) => format!("scoped:{key}"),
            None => "platform".to_owned(),
        };
        sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
            .bind(MEMORY_CAP_LOCK_CLASS)
            .bind(&bucket)
            .execute(&mut *txn)
            .await
            .map_err(store_error)?;

        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM drawboy_memories
            WHERE NOT disabled AND scope = $1
              AND ($2::text IS NULL OR scope_key = $2)
            "#,
        )
        .bind(&entry.scope)
        .bind(&entry.scope_key)
        .fetch_one(&mut *txn)
        .await
        .map_err(store_error)?;
        let count = u64::try_from(count).unwrap_or(0);
        if count >= cap {
            // Dropping the transaction releases the advisory lock with the rollback.
            return Ok(InsertOutcome::CapExceeded { count, cap });
        }

        let row = sqlx::query(
            r#"
            INSERT INTO drawboy_memories (id, scope, scope_key, kind, content, source_session)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING *
            "#,
        )
        .bind(entry.id)
        .bind(&entry.scope)
        .bind(&entry.scope_key)
        .bind(&entry.kind)
        .bind(&entry.content)
        .bind(entry.source_session)
        .fetch_one(&mut *txn)
        .await
        .map_err(store_error)?;
        let saved = record_from(&row).map_err(store_error)?;
        txn.commit().await.map_err(store_error)?;
        Ok(InsertOutcome::Inserted(saved))
    }

    async fn update(
        &self,
        id: Uuid,
        kind: &str,
        content: &str,
        disabled: bool,
    ) -> Result<Option<MemoryRecord>, StoreError> {
        sqlx::query(
            r#"
            UPDATE drawboy_memories
            SET kind = $2, content = $3, disabled = $4, updated_at = now()
            WHERE id = $1
            RETURNING *
            "#,
        )
        .bind(id)
        .bind(kind)
        .bind(content)
        .bind(disabled)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?
        .map(|row| record_from(&row).map_err(store_error))
        .transpose()
    }

    async fn delete(&self, id: Uuid) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM drawboy_memories WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(result.rows_affected() > 0)
    }
}
