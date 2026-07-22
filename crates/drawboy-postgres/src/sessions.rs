//! The session port over `drawboy_sessions`, keeping every fenced-lease invariant in SQL: the
//! claim is one atomic UPDATE-RETURNING (claim-is-read), every fenced write matches on the
//! stable owner token, and all lease timestamps come from the database clock — the only clock
//! replicas share.

use std::time::Duration;

use async_trait::async_trait;
use drawboy_axum::{
    CompletedTurn, DeleteOutcome, SessionRecord, SessionSearchHit, SessionStore, SessionSummary,
    StoreError,
};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::store_error;

pub struct PostgresSessionStore {
    pool: PgPool,
}

impl PostgresSessionStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn record_from(row: &PgRow) -> Result<SessionRecord, sqlx::Error> {
    Ok(SessionRecord {
        id: row.try_get("id")?,
        title: row.try_get("title")?,
        history: row.try_get("history")?,
        turn_token: row.try_get("turn_token")?,
        locked_until: row.try_get("locked_until")?,
        turn_message_id: row.try_get("turn_message_id")?,
        last_message_id: row.try_get("last_message_id")?,
        context_tokens: row.try_get("context_tokens")?,
        summary: row.try_get("summary")?,
        summary_upto: row.try_get("summary_upto")?,
        active_tool_groups: row.try_get("active_tool_groups")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

#[async_trait]
impl SessionStore for PostgresSessionStore {
    async fn create(
        &self,
        id: &str,
        token: Uuid,
        title: &str,
        lease: Duration,
        message_id: &str,
    ) -> Result<SessionRecord, StoreError> {
        let inserted = sqlx::query(
            r#"
            INSERT INTO drawboy_sessions (id, title, turn_token, locked_until, turn_message_id)
            VALUES ($1, $2, $3, now() + make_interval(secs => $4), $5)
            ON CONFLICT (id) DO NOTHING
            RETURNING *
            "#,
        )
        .bind(id)
        .bind(title)
        .bind(token)
        .bind(lease.as_secs_f64())
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        if let Some(row) = inserted {
            return record_from(&row).map_err(store_error);
        }
        // The insert hit an existing row. With kit-minted v4 ids the only real cause is our own
        // landed create being replayed — verify by token and hand the row back; anything else
        // is a genuine collision and must surface, never be adopted.
        let existing = self.get(id).await?.ok_or_else(|| {
            StoreError("session vanished between conflicting insert and read".into())
        })?;
        if existing.turn_token == Some(token) {
            Ok(existing)
        } else {
            Err(StoreError(format!("session id collision on create: {id}")))
        }
    }

    async fn claim(
        &self,
        id: &str,
        token: Uuid,
        lease: Duration,
        message_id: Option<&str>,
    ) -> Result<Option<SessionRecord>, StoreError> {
        sqlx::query(
            r#"
            UPDATE drawboy_sessions
            SET turn_token = $2, locked_until = now() + make_interval(secs => $3), turn_message_id = $4
            WHERE id = $1 AND (locked_until IS NULL OR locked_until < now() OR turn_token = $2)
            RETURNING *
            "#,
        )
        .bind(id)
        .bind(token)
        .bind(lease.as_secs_f64())
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?
        .map(|row| record_from(&row).map_err(store_error))
        .transpose()
    }

    async fn renew(&self, id: &str, token: Uuid, lease: Duration) -> Result<bool, StoreError> {
        let result = sqlx::query(
            r#"
            UPDATE drawboy_sessions
            SET locked_until = now() + make_interval(secs => $3)
            WHERE id = $1 AND turn_token = $2
            "#,
        )
        .bind(id)
        .bind(token)
        .bind(lease.as_secs_f64())
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(result.rows_affected() > 0)
    }

    async fn checkpoint(&self, id: &str, history: Value, token: Uuid) -> Result<bool, StoreError> {
        let result = sqlx::query(
            r#"
            UPDATE drawboy_sessions
            SET history = $2, last_message_id = COALESCE(turn_message_id, last_message_id), updated_at = now()
            WHERE id = $1 AND turn_token = $3
            "#,
        )
        .bind(id)
        .bind(history)
        .bind(token)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(result.rows_affected() > 0)
    }

    async fn complete(&self, id: &str, turn: CompletedTurn) -> Result<bool, StoreError> {
        let result = sqlx::query(
            r#"
            UPDATE drawboy_sessions
            SET history = $2, context_tokens = $4, summary = $5, summary_upto = $6,
                active_tool_groups = $7,
                last_message_id = COALESCE(turn_message_id, last_message_id),
                turn_message_id = NULL, turn_token = NULL, locked_until = NULL, updated_at = now()
            WHERE id = $1 AND turn_token = $3
            "#,
        )
        .bind(id)
        .bind(turn.history)
        .bind(turn.token)
        .bind(turn.context_tokens)
        .bind(turn.summary)
        .bind(turn.summary_upto)
        .bind(turn.active_tool_groups)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(result.rows_affected() > 0)
    }

    async fn get(&self, id: &str) -> Result<Option<SessionRecord>, StoreError> {
        sqlx::query("SELECT * FROM drawboy_sessions WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(store_error)?
            .map(|row| record_from(&row).map_err(store_error))
            .transpose()
    }

    async fn list(&self) -> Result<Vec<SessionSummary>, StoreError> {
        let rows = sqlx::query(
            r#"
            SELECT id, title, created_at, updated_at FROM drawboy_sessions
            ORDER BY updated_at DESC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                Ok(SessionSummary {
                    id: row.try_get("id").map_err(store_error)?,
                    title: row.try_get("title").map_err(store_error)?,
                    created_at: row.try_get("created_at").map_err(store_error)?,
                    updated_at: row.try_get("updated_at").map_err(store_error)?,
                })
            })
            .collect()
    }

    async fn search(&self, query: &str, limit: u64) -> Result<Vec<SessionSearchHit>, StoreError> {
        // ILIKE substring — CJK-safe; metacharacters escaped so user text never becomes a
        // pattern.
        let escaped = query
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        let rows = sqlx::query(
            r#"
            SELECT id, title, summary, updated_at FROM drawboy_sessions
            WHERE title ILIKE $1 OR summary ILIKE $1
            ORDER BY updated_at DESC
            LIMIT $2
            "#,
        )
        .bind(pattern)
        .bind(i64::try_from(limit).unwrap_or(10))
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                Ok(SessionSearchHit {
                    id: row.try_get("id").map_err(store_error)?,
                    title: row.try_get("title").map_err(store_error)?,
                    summary: row.try_get("summary").map_err(store_error)?,
                    updated_at: row.try_get("updated_at").map_err(store_error)?,
                })
            })
            .collect()
    }

    async fn delete(&self, id: &str) -> Result<DeleteOutcome, StoreError> {
        let result = sqlx::query(
            r#"
            DELETE FROM drawboy_sessions
            WHERE id = $1 AND (locked_until IS NULL OR locked_until < now())
            "#,
        )
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        if result.rows_affected() > 0 {
            return Ok(DeleteOutcome::Deleted);
        }
        // Refused or absent — one read disambiguates (the row may also have vanished since).
        Ok(match self.get(id).await? {
            Some(_) => DeleteOutcome::Locked,
            None => DeleteOutcome::NotFound,
        })
    }
}
