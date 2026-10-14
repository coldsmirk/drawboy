//! The memory port over `drawboy_memories` and the `memory_policy` key of `drawboy_settings`. A
//! capped insert serializes its bucket under a transaction-scoped advisory lock, so two
//! concurrent inserts cannot both pass the count.

use async_trait::async_trait;
use drawboy::{MemoryKind, MemoryScope, MemorySettings};
use drawboy_host::store::{InsertOutcome, MemoryRecord, MemoryStore, NewMemory, StoreError};
use sqlx::AssertSqlSafe;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::error::{corrupt, store_error};

const POLICY_KEY: &str = "memory_policy";

/// The advisory-lock class serializing a memory bucket's inserts.
const BUCKET_LOCK_CLASS: i32 = 0x6472_6d65;

const COLUMNS: &str =
    "id, scope, scope_key, kind, content, source_session, disabled, created_at, updated_at";

pub struct PostgresMemoryStore {
    pool: PgPool,
}

impl PostgresMemoryStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn record_from(row: &PgRow) -> Result<MemoryRecord, StoreError> {
    let scope: String = row.try_get("scope").map_err(store_error)?;
    let kind: String = row.try_get("kind").map_err(store_error)?;
    let scope = MemoryScope::parse(&scope).ok_or_else(|| corrupt("memory scope", &scope))?;
    let kind = MemoryKind::parse(&kind).ok_or_else(|| corrupt("memory kind", &kind))?;
    let read = || -> Result<MemoryRecord, sqlx::Error> {
        Ok(MemoryRecord {
            id: row.try_get("id")?,
            scope,
            scope_key: row.try_get("scope_key")?,
            kind,
            content: row.try_get("content")?,
            source_session: row.try_get("source_session")?,
            disabled: row.try_get("disabled")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    };
    read().map_err(store_error)
}

fn records(rows: &[PgRow]) -> Result<Vec<MemoryRecord>, StoreError> {
    rows.iter().map(record_from).collect()
}

#[async_trait]
impl MemoryStore for PostgresMemoryStore {
    async fn policy(&self) -> Result<Option<MemorySettings>, StoreError> {
        let stored: Option<(String,)> =
            sqlx::query_as("SELECT value::text FROM drawboy_settings WHERE key = $1")
                .bind(POLICY_KEY)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
        stored
            .map(|(value,)| {
                serde_json::from_str(&value).map_err(|error| corrupt("memory policy", error))
            })
            .transpose()
    }

    async fn put_policy(&self, policy: &MemorySettings) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO drawboy_settings (key, value) VALUES ($1, $2::json) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
        )
        .bind(POLICY_KEY)
        .bind(serde_json::to_string(policy).expect("the policy always serializes"))
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    async fn for_turn(&self, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM drawboy_memories \
             WHERE NOT disabled AND (scope = 'platform' OR (scope = 'scoped' AND scope_key = $1)) \
             ORDER BY created_at DESC, id DESC"
        )))
        .bind(scope_key)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        records(&rows)
    }

    async fn list(
        &self,
        scope: Option<MemoryScope>,
        scope_key: Option<&str>,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM drawboy_memories \
             WHERE ($1::text IS NULL OR scope = $1) AND ($2::text IS NULL OR scope_key = $2) \
             ORDER BY created_at DESC, id DESC"
        )))
        .bind(scope.map(MemoryScope::as_str))
        .bind(scope_key)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        records(&rows)
    }

    async fn get(&self, id: &str) -> Result<Option<MemoryRecord>, StoreError> {
        sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM drawboy_memories WHERE id = $1"
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?
        .map(|row| record_from(&row))
        .transpose()
    }

    async fn insert(&self, entry: &NewMemory, cap: u64) -> Result<InsertOutcome, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        let bucket = format!(
            "{}:{}",
            entry.scope.as_str(),
            entry.scope_key.as_deref().unwrap_or_default()
        );
        sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
            .bind(BUCKET_LOCK_CLASS)
            .bind(&bucket)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let (count,): (i64,) = sqlx::query_as(
            "SELECT count(*) FROM drawboy_memories \
             WHERE NOT disabled AND scope = $1 AND scope_key IS NOT DISTINCT FROM $2",
        )
        .bind(entry.scope.as_str())
        .bind(&entry.scope_key)
        .fetch_one(&mut *transaction)
        .await
        .map_err(store_error)?;
        let count = u64::try_from(count).unwrap_or_default();
        if count >= cap {
            transaction.rollback().await.map_err(store_error)?;
            return Ok(InsertOutcome::CapExceeded { count, cap });
        }
        let row = sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO drawboy_memories (id, scope, scope_key, kind, content, source_session) \
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING {COLUMNS}"
        )))
        .bind(&entry.id)
        .bind(entry.scope.as_str())
        .bind(&entry.scope_key)
        .bind(entry.kind.as_str())
        .bind(&entry.content)
        .bind(&entry.source_session)
        .fetch_one(&mut *transaction)
        .await
        .map_err(store_error)?;
        let record = record_from(&row)?;
        transaction.commit().await.map_err(store_error)?;
        Ok(InsertOutcome::Inserted(record))
    }

    async fn update(
        &self,
        id: &str,
        kind: MemoryKind,
        content: &str,
        disabled: bool,
    ) -> Result<Option<MemoryRecord>, StoreError> {
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE drawboy_memories SET kind = $2, content = $3, disabled = $4, updated_at = now() \
             WHERE id = $1 RETURNING {COLUMNS}"
        )))
        .bind(id)
        .bind(kind.as_str())
        .bind(content)
        .bind(disabled)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?
        .map(|row| record_from(&row))
        .transpose()
    }

    async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        Ok(sqlx::query("DELETE FROM drawboy_memories WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(store_error)?
            .rows_affected()
            > 0)
    }
}
