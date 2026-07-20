//! Cross-replica delivery of interaction answers over Postgres NOTIFY.
//!
//! A parked interaction (an approval card or an `ask_question` card) is a oneshot living in the
//! memory of the replica that runs the turn, but the answer `POST` may land on any replica
//! behind the load balancer. The receiving replica resolves its local broker when it can, and
//! otherwise broadcasts the answer on [`INTERACTION_CHANNEL`] ([`PostgresRelay`]); the
//! [`RelayListener`] is the listening side — every replica runs one, and the holder of the
//! interaction id resolves it.
//!
//! There is nothing to resync: delivery is best-effort by design, and an answer lost to a
//! reconnect gap on the holding replica leaves its tool parked with the client's card already
//! cleared — recovery is coarse but real (cancelling the turn unparks the tool as unanswered;
//! the question can be asked again), and a single-replica deployment resolves every answer
//! locally without entering this relay. Resolution stays idempotent — a second answer to a gone
//! id is refused locally and not re-broadcast.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use drawboy::InteractionBroker;
use drawboy_axum::{InteractionRelay, StoreError};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use uuid::Uuid;

use crate::error::store_error;

/// The NOTIFY channel — drawboy-prefixed so the relay never collides with a host's own
/// channels.
pub const INTERACTION_CHANNEL: &str = "drawboy_interaction";

/// Reconnect backoff bounds for when the `LISTEN` connection cannot be (re)established.
const MIN_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// The broadcasting half: implements the kit's [`InteractionRelay`] port.
pub struct PostgresRelay {
    pool: PgPool,
}

impl PostgresRelay {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl InteractionRelay for PostgresRelay {
    async fn broadcast(&self, id: Uuid, response: &Value) -> Result<(), StoreError> {
        let payload = json!({ "id": id, "response": response }).to_string();
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(INTERACTION_CHANNEL)
            .bind(payload)
            .execute(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(())
    }
}

/// The listening half: resolves relayed answers against this process's broker. Spawn one per
/// process (`Assistant::interaction_broker` hands out the broker).
pub struct RelayListener {
    pool: PgPool,
    broker: Arc<InteractionBroker>,
}

impl RelayListener {
    pub fn new(pool: PgPool, broker: Arc<InteractionBroker>) -> Self {
        Self { pool, broker }
    }

    /// Spawn the listener loop on the current runtime; it runs until the process exits,
    /// rebuilding the connection under exponential backoff.
    pub fn spawn(self) {
        tokio::spawn(self.run());
    }

    async fn run(self) {
        let mut backoff = MIN_BACKOFF;
        loop {
            match self.listen().await {
                Ok(listener) => {
                    backoff = MIN_BACKOFF;
                    let error = self.serve(listener).await;
                    tracing::warn!(%error, "drawboy interaction relay connection lost; reconnecting");
                }
                Err(error) => {
                    tracing::warn!(%error, "drawboy interaction relay could not connect; retrying");
                }
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }

    async fn listen(&self) -> Result<PgListener, StoreError> {
        let mut listener = PgListener::connect_with(&self.pool)
            .await
            .map_err(store_error)?;
        listener
            .listen(INTERACTION_CHANNEL)
            .await
            .map_err(store_error)?;
        Ok(listener)
    }

    async fn serve(&self, mut listener: PgListener) -> StoreError {
        loop {
            match listener.try_recv().await {
                Ok(Some(notification)) => self.deliver(notification.payload()),
                // Transparent sqlx reconnect; nothing to resync (see the module docs).
                Ok(None) => {}
                Err(error) => return store_error(error),
            }
        }
    }

    /// Parse one relayed answer (`{"id": "<uuid>", "response": {...}}`) and resolve it against
    /// the local broker. A miss is normal — every replica hears every broadcast, and exactly
    /// one holds the interaction.
    fn deliver(&self, payload: &str) {
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            tracing::warn!("drawboy interaction relay received an unparseable payload");
            return;
        };
        let Some(id) = value
            .get("id")
            .and_then(Value::as_str)
            .and_then(|raw| Uuid::parse_str(raw).ok())
        else {
            tracing::warn!("drawboy interaction relay payload carried no valid id");
            return;
        };
        let Some(response) = value.get("response").cloned() else {
            tracing::warn!("drawboy interaction relay payload carried no response");
            return;
        };
        self.broker.resolve(id, response);
    }
}
