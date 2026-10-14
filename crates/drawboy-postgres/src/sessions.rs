//! The session port over `drawboy_sessions`, `drawboy_entries`, and `drawboy_folds`. Every
//! fenced write runs in one transaction that first locks the session row (`FOR UPDATE`) and
//! checks the token — a writer holding a stale token finds the row changed and writes nothing —
//! and every lease timestamp comes from the database clock, the only clock replicas share.

use std::time::Duration;

use async_trait::async_trait;
use drawboy::{
    InteractionKind, Occupancy, ParkedInteraction, StoredEntry, StoredFold, UsageSource,
};
use drawboy_host::Principal;
use drawboy_host::store::{
    CancelOutcome, ClaimOutcome, ClaimRequest, CompleteOutcome, DeleteOutcome, FoldRow, Lease,
    LeaseStatus, NewSession, SessionCursor, SessionMeta, SessionRead, SessionSearchHit,
    SessionStart, SessionStore, SessionSummary, StoreError, TurnCommit,
};
use sqlx::AssertSqlSafe;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::store_error;

/// The metadata columns, with the lease's liveness judged on the database clock.
const META: &str = "id, owner, title, length, occupancy, occupancy_estimated, active_groups, \
                    turn_message_id, last_message_id, parked_id, parked_kind, created_at, \
                    updated_at, (turn_token IS NOT NULL AND locked_until > now()) AS turn_active";

pub struct PostgresSessionStore {
    pool: PgPool,
}

impl PostgresSessionStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn begin(&self) -> Result<Transaction<'static, Postgres>, StoreError> {
        self.pool.begin().await.map_err(store_error)
    }
}

fn meta_from(row: &PgRow) -> Result<SessionMeta, StoreError> {
    let read = || -> Result<SessionMeta, sqlx::Error> {
        let turn_active: bool = row.try_get("turn_active")?;
        let turn_message_id: Option<String> = row.try_get("turn_message_id")?;
        let parked_id: Option<String> = row.try_get("parked_id")?;
        let parked_kind: Option<String> = row.try_get("parked_kind")?;
        Ok(SessionMeta {
            id: row.try_get("id")?,
            owner: Principal::new(row.try_get::<String, _>("owner")?),
            title: row.try_get("title")?,
            length: u32::try_from(row.try_get::<i32, _>("length")?).unwrap_or_default(),
            occupancy: occupancy_from(
                row.try_get("occupancy")?,
                row.try_get("occupancy_estimated")?,
            ),
            active_groups: row.try_get("active_groups")?,
            turn_active,
            turn_message_id: turn_message_id.filter(|_| turn_active),
            last_message_id: row.try_get("last_message_id")?,
            parked: parked_id
                .zip(parked_kind.as_deref().and_then(kind_from))
                .filter(|_| turn_active)
                .map(|(id, kind)| ParkedInteraction { id, kind }),
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    };
    read().map_err(store_error)
}

/// A card's kind as the `parked_kind` column holds it.
fn kind_name(kind: InteractionKind) -> &'static str {
    match kind {
        InteractionKind::Question => "question",
        InteractionKind::Approval => "approval",
    }
}

fn kind_from(name: &str) -> Option<InteractionKind> {
    match name {
        "question" => Some(InteractionKind::Question),
        "approval" => Some(InteractionKind::Approval),
        _ => None,
    }
}

fn occupancy_from(tokens: Option<i64>, estimated: bool) -> Option<Occupancy> {
    let tokens = u64::try_from(tokens?).ok()?;
    let source = if estimated {
        UsageSource::Estimated
    } else {
        UsageSource::Reported
    };
    Some(Occupancy { tokens, source })
}

fn entry_from(row: &PgRow) -> Result<StoredEntry, StoreError> {
    let read = || -> Result<StoredEntry, sqlx::Error> {
        Ok(StoredEntry {
            format: stored_format(row.try_get::<i16, _>("format")?),
            body: row.try_get("body")?,
        })
    };
    read().map_err(store_error)
}

fn fold_from(row: &PgRow) -> Result<FoldRow, StoreError> {
    let read = || -> Result<FoldRow, sqlx::Error> {
        Ok(FoldRow {
            at: position(row.try_get::<i32, _>("at")?),
            upto: position(row.try_get::<i32, _>("upto")?),
            record: StoredFold {
                format: stored_format(row.try_get::<i16, _>("format")?),
                body: row.try_get("body")?,
            },
        })
    };
    read().map_err(store_error)
}

fn stored_format(format: i16) -> u16 {
    u16::try_from(format).unwrap_or_default()
}

fn position(value: i32) -> u32 {
    u32::try_from(value).unwrap_or_default()
}

/// A position as the column type.
fn column(position: u32) -> Result<i32, StoreError> {
    i32::try_from(position)
        .map_err(|_| StoreError::Permanent(format!("position {position} is out of range")))
}

fn seconds(duration: Duration) -> f64 {
    duration.as_secs_f64()
}

/// The lease columns of a locked session row.
struct Locked {
    length: u32,
    token: Option<Uuid>,
    last_turn_token: Option<Uuid>,
    cancel_requested: bool,
}

/// Lock a session row for a fenced write. `None` when the session is gone.
async fn lock(
    transaction: &mut Transaction<'static, Postgres>,
    session_id: &str,
) -> Result<Option<Locked>, StoreError> {
    let row = sqlx::query(
        "SELECT length, turn_token, last_turn_token, cancel_requested FROM drawboy_sessions \
         WHERE id = $1 FOR UPDATE",
    )
    .bind(session_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(store_error)?;
    row.map(|row| -> Result<Locked, StoreError> {
        let read = || -> Result<Locked, sqlx::Error> {
            Ok(Locked {
                length: position(row.try_get("length")?),
                token: row.try_get("turn_token")?,
                last_turn_token: row.try_get("last_turn_token")?,
                cancel_requested: row.try_get("cancel_requested")?,
            })
        };
        read().map_err(store_error)
    })
    .transpose()
}

/// Replace a session's entries from `base` on (the session row is locked by the caller).
async fn write_entries(
    transaction: &mut Transaction<'static, Postgres>,
    session_id: &str,
    locked: &Locked,
    base: u32,
    entries: &[StoredEntry],
) -> Result<u32, StoreError> {
    if base > locked.length {
        return Err(StoreError::Permanent(format!(
            "a write at position {base} is past the transcript's end ({})",
            locked.length
        )));
    }
    sqlx::query("DELETE FROM drawboy_entries WHERE session_id = $1 AND position >= $2")
        .bind(session_id)
        .bind(column(base)?)
        .execute(&mut **transaction)
        .await
        .map_err(store_error)?;
    if !entries.is_empty() {
        let formats: Vec<i16> = entries
            .iter()
            .map(|entry| i16::try_from(entry.format).unwrap_or(i16::MAX))
            .collect();
        let bodies: Vec<&str> = entries.iter().map(|entry| entry.body.as_str()).collect();
        sqlx::query(
            "INSERT INTO drawboy_entries (session_id, position, format, body) \
             SELECT $1, ($2 + t.ordinality - 1)::integer, t.format, t.body::json \
             FROM UNNEST($3::smallint[], $4::text[]) WITH ORDINALITY AS t(format, body)",
        )
        .bind(session_id)
        .bind(column(base)?)
        .bind(formats)
        .bind(bodies)
        .execute(&mut **transaction)
        .await
        .map_err(store_error)?;
    }
    let length = base
        + u32::try_from(entries.len())
            .map_err(|_| StoreError::Permanent("too many entries".to_owned()))?;
    Ok(length)
}

fn status(locked: &Locked, token: Uuid) -> LeaseStatus {
    if locked.token != Some(token) {
        LeaseStatus::Lost
    } else if locked.cancel_requested {
        LeaseStatus::CancelRequested
    } else {
        LeaseStatus::Held
    }
}

/// Escape `LIKE` metacharacters (the default escape is the backslash).
fn like_pattern(query: &str) -> String {
    let escaped = query
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

#[async_trait]
impl SessionStore for PostgresSessionStore {
    async fn create(&self, session: &NewSession) -> Result<Option<SessionMeta>, StoreError> {
        let inserted = sqlx::query(AssertSqlSafe(format!(
            "INSERT INTO drawboy_sessions (id, owner, title, turn_token, locked_until, turn_message_id) \
             VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5), $6) \
             ON CONFLICT (id) DO NOTHING RETURNING {META}"
        )))
        .bind(&session.id)
        .bind(session.owner.id())
        .bind(&session.title)
        .bind(session.token)
        .bind(seconds(session.lease))
        .bind(&session.message_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        if let Some(row) = inserted {
            return meta_from(&row).map(Some);
        }
        // The id exists: this token's own create landing earlier (a replay), or someone else's.
        let replay = sqlx::query(AssertSqlSafe(format!(
            "SELECT {META} FROM drawboy_sessions WHERE id = $1 AND owner = $2 AND turn_token = $3"
        )))
        .bind(&session.id)
        .bind(session.owner.id())
        .bind(session.token)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        replay.map(|row| meta_from(&row)).transpose()
    }

    async fn claim(&self, request: &ClaimRequest) -> Result<ClaimOutcome, StoreError> {
        let mut transaction = self.begin().await?;
        let claimed = sqlx::query(AssertSqlSafe(format!(
            "UPDATE drawboy_sessions \
             SET turn_token = $3, locked_until = now() + make_interval(secs => $4), \
                 turn_message_id = $5, cancel_requested = false, parked_id = NULL, \
                 parked_kind = NULL \
             WHERE id = $1 AND owner = $2 \
               AND (turn_token IS NULL OR locked_until <= now() OR turn_token = $3) \
             RETURNING {META}"
        )))
        .bind(&request.session_id)
        .bind(request.owner.id())
        .bind(request.token)
        .bind(seconds(request.lease))
        .bind(&request.message_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?;
        let Some(row) = claimed else {
            let exists: Option<(bool,)> =
                sqlx::query_as("SELECT true FROM drawboy_sessions WHERE id = $1 AND owner = $2")
                    .bind(&request.session_id)
                    .bind(request.owner.id())
                    .fetch_optional(&mut *transaction)
                    .await
                    .map_err(store_error)?;
            transaction.rollback().await.map_err(store_error)?;
            return Ok(if exists.is_some() {
                ClaimOutcome::Busy
            } else {
                ClaimOutcome::NotFound
            });
        };
        let meta = meta_from(&row)?;
        let fold = sqlx::query(
            "SELECT at, upto, format, body::text AS body FROM drawboy_folds \
             WHERE session_id = $1 ORDER BY seq DESC LIMIT 1",
        )
        .bind(&request.session_id)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?
        .map(|row| fold_from(&row))
        .transpose()?;
        let watermark = fold.as_ref().map_or(0, |fold| fold.upto);
        let tail = sqlx::query(
            "SELECT format, body::text AS body FROM drawboy_entries \
             WHERE session_id = $1 AND position >= $2 ORDER BY position",
        )
        .bind(&request.session_id)
        .bind(column(watermark)?)
        .fetch_all(&mut *transaction)
        .await
        .map_err(store_error)?
        .iter()
        .map(entry_from)
        .collect::<Result<Vec<_>, _>>()?;
        transaction.commit().await.map_err(store_error)?;
        Ok(ClaimOutcome::Claimed(Box::new(SessionStart {
            meta,
            fold,
            tail,
        })))
    }

    async fn renew(&self, lease: &Lease, duration: Duration) -> Result<LeaseStatus, StoreError> {
        let renewed: Option<(bool,)> = sqlx::query_as(
            "UPDATE drawboy_sessions SET locked_until = now() + make_interval(secs => $3) \
             WHERE id = $1 AND turn_token = $2 RETURNING cancel_requested",
        )
        .bind(&lease.session_id)
        .bind(lease.token)
        .bind(seconds(duration))
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(match renewed {
            None => LeaseStatus::Lost,
            Some((true,)) => LeaseStatus::CancelRequested,
            Some((false,)) => LeaseStatus::Held,
        })
    }

    async fn checkpoint(
        &self,
        lease: &Lease,
        base: u32,
        entries: &[StoredEntry],
    ) -> Result<LeaseStatus, StoreError> {
        let mut transaction = self.begin().await?;
        let Some(locked) = lock(&mut transaction, &lease.session_id).await? else {
            return Ok(LeaseStatus::Lost);
        };
        let verdict = status(&locked, lease.token);
        if verdict == LeaseStatus::Lost {
            return Ok(verdict);
        }
        let length =
            write_entries(&mut transaction, &lease.session_id, &locked, base, entries).await?;
        sqlx::query(
            "UPDATE drawboy_sessions SET length = $2, updated_at = now(), \
                 last_message_id = CASE WHEN $3 AND turn_message_id IS NOT NULL \
                     THEN turn_message_id ELSE last_message_id END \
             WHERE id = $1",
        )
        .bind(&lease.session_id)
        .bind(column(length)?)
        .bind(!entries.is_empty())
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        Ok(verdict)
    }

    async fn park(
        &self,
        lease: &Lease,
        interaction: Option<&ParkedInteraction>,
    ) -> Result<LeaseStatus, StoreError> {
        let parked: Option<(bool,)> = sqlx::query_as(
            "UPDATE drawboy_sessions SET parked_id = $3, parked_kind = $4 \
             WHERE id = $1 AND turn_token = $2 RETURNING cancel_requested",
        )
        .bind(&lease.session_id)
        .bind(lease.token)
        .bind(interaction.map(|parked| parked.id.as_str()))
        .bind(interaction.map(|parked| kind_name(parked.kind)))
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(match parked {
            None => LeaseStatus::Lost,
            Some((true,)) => LeaseStatus::CancelRequested,
            Some((false,)) => LeaseStatus::Held,
        })
    }

    async fn complete(
        &self,
        lease: &Lease,
        commit: &TurnCommit,
    ) -> Result<CompleteOutcome, StoreError> {
        let mut transaction = self.begin().await?;
        let Some(locked) = lock(&mut transaction, &lease.session_id).await? else {
            return Ok(CompleteOutcome::Superseded);
        };
        if locked.token != Some(lease.token) {
            return Ok(if locked.last_turn_token == Some(lease.token) {
                CompleteOutcome::AlreadyCommitted
            } else {
                CompleteOutcome::Superseded
            });
        }
        let length = write_entries(
            &mut transaction,
            &lease.session_id,
            &locked,
            commit.base,
            &commit.entries,
        )
        .await?;
        if !commit.folds.is_empty() {
            let ats = commit
                .folds
                .iter()
                .map(|fold| column(fold.at))
                .collect::<Result<Vec<_>, _>>()?;
            let uptos = commit
                .folds
                .iter()
                .map(|fold| column(fold.upto))
                .collect::<Result<Vec<_>, _>>()?;
            let formats: Vec<i16> = commit
                .folds
                .iter()
                .map(|fold| i16::try_from(fold.record.format).unwrap_or(i16::MAX))
                .collect();
            let bodies: Vec<&str> = commit
                .folds
                .iter()
                .map(|fold| fold.record.body.as_str())
                .collect();
            sqlx::query(
                "INSERT INTO drawboy_folds (session_id, seq, at, upto, format, body) \
                 SELECT $1, \
                        (SELECT coalesce(max(seq), 0) FROM drawboy_folds WHERE session_id = $1) \
                            + t.ordinality::integer, \
                        t.at, t.upto, t.format, t.body::json \
                 FROM UNNEST($2::integer[], $3::integer[], $4::smallint[], $5::text[]) \
                      WITH ORDINALITY AS t(at, upto, format, body)",
            )
            .bind(&lease.session_id)
            .bind(ats)
            .bind(uptos)
            .bind(formats)
            .bind(bodies)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        }
        sqlx::query(
            "UPDATE drawboy_sessions SET \
                 length = $2, occupancy = $3, occupancy_estimated = $6, active_groups = $4, \
                 last_message_id = CASE WHEN $5 AND turn_message_id IS NOT NULL \
                     THEN turn_message_id ELSE last_message_id END, \
                 last_turn_token = turn_token, turn_token = NULL, locked_until = NULL, \
                 turn_message_id = NULL, cancel_requested = false, parked_id = NULL, \
                 parked_kind = NULL, updated_at = now() \
             WHERE id = $1",
        )
        .bind(&lease.session_id)
        .bind(column(length)?)
        .bind(
            commit
                .occupancy
                .and_then(|occupancy| i64::try_from(occupancy.tokens).ok()),
        )
        .bind(&commit.active_groups)
        .bind(!commit.entries.is_empty())
        .bind(
            commit
                .occupancy
                .is_some_and(|occupancy| occupancy.source == UsageSource::Estimated),
        )
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        Ok(CompleteOutcome::Committed)
    }

    async fn release(&self, lease: &Lease) -> Result<LeaseStatus, StoreError> {
        let released: Option<(bool,)> = sqlx::query_as(
            "UPDATE drawboy_sessions SET turn_token = NULL, locked_until = NULL, \
                 turn_message_id = NULL, cancel_requested = false, parked_id = NULL, \
                 parked_kind = NULL \
             WHERE id = $1 AND turn_token = $2 RETURNING true",
        )
        .bind(&lease.session_id)
        .bind(lease.token)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(if released.is_some() {
            LeaseStatus::Held
        } else {
            LeaseStatus::Lost
        })
    }

    async fn request_cancel(
        &self,
        owner: &Principal,
        session_id: &str,
        message_id: &str,
    ) -> Result<CancelOutcome, StoreError> {
        let requested: Option<(bool,)> = sqlx::query_as(
            "UPDATE drawboy_sessions SET cancel_requested = true \
             WHERE id = $1 AND owner = $2 AND turn_token IS NOT NULL AND locked_until > now() \
               AND turn_message_id = $3 \
             RETURNING true",
        )
        .bind(session_id)
        .bind(owner.id())
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        if requested.is_some() {
            return Ok(CancelOutcome::Requested);
        }
        let exists: Option<(bool,)> =
            sqlx::query_as("SELECT true FROM drawboy_sessions WHERE id = $1 AND owner = $2")
                .bind(session_id)
                .bind(owner.id())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
        Ok(if exists.is_some() {
            CancelOutcome::Idle
        } else {
            CancelOutcome::NotFound
        })
    }

    async fn meta(
        &self,
        owner: &Principal,
        session_id: &str,
    ) -> Result<Option<SessionMeta>, StoreError> {
        sqlx::query(AssertSqlSafe(format!(
            "SELECT {META} FROM drawboy_sessions WHERE id = $1 AND owner = $2"
        )))
        .bind(session_id)
        .bind(owner.id())
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?
        .map(|row| meta_from(&row))
        .transpose()
    }

    async fn read(
        &self,
        owner: &Principal,
        session_id: &str,
        since: u32,
    ) -> Result<Option<SessionRead>, StoreError> {
        let mut transaction = self.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let Some(row) = sqlx::query(AssertSqlSafe(format!(
            "SELECT {META} FROM drawboy_sessions WHERE id = $1 AND owner = $2"
        )))
        .bind(session_id)
        .bind(owner.id())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?
        else {
            return Ok(None);
        };
        let meta = meta_from(&row)?;
        let since_column = i32::try_from(since).unwrap_or(i32::MAX);
        let entries = sqlx::query(
            "SELECT format, body::text AS body FROM drawboy_entries \
             WHERE session_id = $1 AND position >= $2 ORDER BY position",
        )
        .bind(session_id)
        .bind(since_column)
        .fetch_all(&mut *transaction)
        .await
        .map_err(store_error)?
        .iter()
        .map(entry_from)
        .collect::<Result<Vec<_>, _>>()?;
        let folds = sqlx::query(
            "SELECT at, upto, format, body::text AS body FROM drawboy_folds \
             WHERE session_id = $1 AND at >= $2 ORDER BY seq",
        )
        .bind(session_id)
        .bind(since_column)
        .fetch_all(&mut *transaction)
        .await
        .map_err(store_error)?
        .iter()
        .map(fold_from)
        .collect::<Result<Vec<_>, _>>()?;
        transaction.commit().await.map_err(store_error)?;
        Ok(Some(SessionRead {
            meta,
            entries,
            folds,
        }))
    }

    async fn list(
        &self,
        owner: &Principal,
        cursor: Option<&SessionCursor>,
        limit: u32,
    ) -> Result<Vec<SessionSummary>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, title, created_at, updated_at, \
                    (turn_token IS NOT NULL AND locked_until > now()) AS turn_active \
             FROM drawboy_sessions \
             WHERE owner = $1 AND ($2::timestamptz IS NULL OR (updated_at, id) < ($2, $3)) \
             ORDER BY updated_at DESC, id DESC LIMIT $4",
        )
        .bind(owner.id())
        .bind(cursor.map(|cursor| cursor.updated_at))
        .bind(cursor.map(|cursor| cursor.id.as_str()))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                let read = || -> Result<SessionSummary, sqlx::Error> {
                    Ok(SessionSummary {
                        id: row.try_get("id")?,
                        title: row.try_get("title")?,
                        turn_active: row.try_get("turn_active")?,
                        created_at: row.try_get("created_at")?,
                        updated_at: row.try_get("updated_at")?,
                    })
                };
                read().map_err(store_error)
            })
            .collect()
    }

    async fn search(
        &self,
        owner: &Principal,
        query: &str,
        limit: u32,
    ) -> Result<Vec<SessionSearchHit>, StoreError> {
        let rows = sqlx::query(
            "SELECT s.id, s.title, s.updated_at, f.memo \
             FROM drawboy_sessions s \
             LEFT JOIN LATERAL ( \
                 SELECT body->>'memo' AS memo FROM drawboy_folds \
                 WHERE session_id = s.id ORDER BY seq DESC LIMIT 1 \
             ) f ON true \
             WHERE s.owner = $1 AND (s.title ILIKE $2 OR f.memo ILIKE $2) \
             ORDER BY s.updated_at DESC, s.id DESC LIMIT $3",
        )
        .bind(owner.id())
        .bind(like_pattern(query))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.iter()
            .map(|row| {
                let read = || -> Result<SessionSearchHit, sqlx::Error> {
                    Ok(SessionSearchHit {
                        id: row.try_get("id")?,
                        title: row.try_get("title")?,
                        memo: row.try_get("memo")?,
                        updated_at: row.try_get("updated_at")?,
                    })
                };
                read().map_err(store_error)
            })
            .collect()
    }

    async fn delete(
        &self,
        owner: &Principal,
        session_id: &str,
    ) -> Result<DeleteOutcome, StoreError> {
        let deleted: Option<(bool,)> = sqlx::query_as(
            "DELETE FROM drawboy_sessions WHERE id = $1 AND owner = $2 \
               AND NOT (turn_token IS NOT NULL AND locked_until > now()) \
             RETURNING true",
        )
        .bind(session_id)
        .bind(owner.id())
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        if deleted.is_some() {
            return Ok(DeleteOutcome::Deleted);
        }
        let exists: Option<(bool,)> =
            sqlx::query_as("SELECT true FROM drawboy_sessions WHERE id = $1 AND owner = $2")
                .bind(session_id)
                .bind(owner.id())
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
        Ok(if exists.is_some() {
            DeleteOutcome::Busy
        } else {
            DeleteOutcome::NotFound
        })
    }
}

#[cfg(test)]
mod tests {
    use super::like_pattern;

    #[test]
    fn like_metacharacters_are_escaped() {
        assert_eq!(like_pattern("50%_off\\"), "%50\\%\\_off\\\\%");
    }
}
