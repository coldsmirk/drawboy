//! Cross-replica signals over Postgres: answers are recorded in `drawboy_interaction_answers`
//! and announced — by id only — on [`ANSWER_CHANNEL`]; the replica holding the card takes its
//! answer from the table. Cancels are announced on [`CANCEL_CHANNEL`] (the session row carries
//! them durably besides; the turn's renewal reads it). Every replica listens on a dedicated
//! connection, and after every (re)connect it collects the answers its parked cards may have
//! missed during the gap — so no answer is lost to a dropped connection.

use std::time::Duration;

use async_trait::async_trait;
use drawboy::InteractionAnswer;
use drawboy_host::RelaySink;
use drawboy_host::store::{Published, Relay, RelayedAnswer, StoreError};
use sqlx::AssertSqlSafe;
use sqlx::PgPool;
use sqlx::postgres::PgListener;

use crate::error::store_error;

/// The channel announcing a recorded answer (payload: the interaction id).
pub const ANSWER_CHANNEL: &str = "drawboy_answer";

/// The channel announcing a cancel (payload: `{"session_id": …, "message_id": …}` — the turn
/// to stop, named by the message that started it).
pub const CANCEL_CHANNEL: &str = "drawboy_cancel";

/// How long an untaken answer is kept (its card is long gone by then).
const ANSWER_RETENTION: &str = "1 day";

/// Reconnect backoff for the listening connection.
const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// The relay over Postgres.
#[derive(Clone)]
pub struct PostgresRelay {
    pool: PgPool,
}

impl PostgresRelay {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl Relay for PostgresRelay {
    async fn publish_answer(&self, answer: &RelayedAnswer) -> Result<Published, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query(AssertSqlSafe(format!(
            "DELETE FROM drawboy_interaction_answers WHERE created_at < now() - interval '{ANSWER_RETENTION}'"
        )))
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        sqlx::query(
            "INSERT INTO drawboy_interaction_answers (interaction_id, session_id, answer) \
             VALUES ($1, $2, $3::json) \
             ON CONFLICT (interaction_id) DO UPDATE SET \
                 session_id = EXCLUDED.session_id, answer = EXCLUDED.answer, created_at = now()",
        )
        .bind(&answer.interaction_id)
        .bind(&answer.session_id)
        .bind(answer.answer.to_value().to_string())
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        // Delivered at commit, together with the row it announces.
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(ANSWER_CHANNEL)
            .bind(&answer.interaction_id)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        Ok(Published::Relayed)
    }

    async fn take_answers(
        &self,
        interaction_ids: &[String],
    ) -> Result<Vec<RelayedAnswer>, StoreError> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(
            "DELETE FROM drawboy_interaction_answers WHERE interaction_id = ANY($1) \
             RETURNING session_id, interaction_id, answer::text",
        )
        .bind(interaction_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(rows
            .into_iter()
            .filter_map(|(session_id, interaction_id, answer)| {
                let parsed = serde_json::from_str(&answer)
                    .map_err(|error| error.to_string())
                    .and_then(|value| InteractionAnswer::parse(&value));
                match parsed {
                    Ok(answer) => Some(RelayedAnswer {
                        session_id,
                        interaction_id,
                        answer,
                    }),
                    Err(error) => {
                        tracing::warn!(%interaction_id, %error, "dropping an unreadable relayed answer");
                        None
                    }
                }
            })
            .collect())
    }

    async fn publish_cancel(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<Published, StoreError> {
        let payload = serde_json::json!({ "session_id": session_id, "message_id": message_id });
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(CANCEL_CHANNEL)
            .bind(payload.to_string())
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(Published::Relayed)
    }

    fn listen(&self, sink: RelaySink) {
        tokio::spawn(listen(self.pool.clone(), sink));
    }
}

/// A cancel announcement, handed to the sink (one this replica cannot read is dropped: the
/// session row carries the request durably, and the turn's renewal reads it).
fn cancel_published(sink: &RelaySink, payload: &str) {
    let turn: serde_json::Value = serde_json::from_str(payload).unwrap_or_default();
    match (turn["session_id"].as_str(), turn["message_id"].as_str()) {
        (Some(session_id), Some(message_id)) => sink.cancel_published(session_id, message_id),
        _ => tracing::warn!(%payload, "dropping an unreadable cancel announcement"),
    }
}

/// The listening loop: a dedicated connection, rebuilt under backoff until the assistant shuts
/// down, which drops it.
async fn listen(pool: PgPool, sink: RelaySink) {
    let mut backoff = MIN_BACKOFF;
    loop {
        let served = tokio::select! {
            () = sink.closed() => return,
            served = serve(&pool, &sink) => served,
        };
        match served {
            Ok(()) => backoff = MIN_BACKOFF,
            Err(error) => {
                tracing::warn!(%error, ?backoff, "the relay listener lost its connection; reconnecting");
                tokio::select! {
                    () = sink.closed() => return,
                    () = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

/// One listener's life: listen, collect what a gap may have missed, then deliver until the
/// connection fails for good. The listener reconnects on its own after a lost connection — and
/// says so (`try_recv` answers `None` once it listens again), which is when the answers
/// announced during the gap are collected.
async fn serve(pool: &PgPool, sink: &RelaySink) -> Result<(), sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener
        .listen_all([ANSWER_CHANNEL, CANCEL_CHANNEL])
        .await?;
    sink.resync().await;
    loop {
        let Some(notification) = listener.try_recv().await? else {
            tracing::warn!(
                "the relay listener reconnected; collecting what the gap may have missed"
            );
            sink.resync().await;
            continue;
        };
        match notification.channel() {
            ANSWER_CHANNEL => sink.answer_published(notification.payload()).await,
            CANCEL_CHANNEL => cancel_published(sink, notification.payload()),
            _ => {}
        }
    }
}
