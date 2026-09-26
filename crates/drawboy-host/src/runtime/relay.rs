//! This replica's side of the relay: the turns it runs, and where the other replicas' signals
//! land.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use drawboy::{CancelReason, InteractionBroker, TurnCancel};

use crate::store::Relay;

/// The turns this replica runs, by session — what a cancel finds.
#[derive(Default)]
pub(crate) struct TurnRegistry {
    turns: Mutex<HashMap<String, TurnCancel>>,
}

impl TurnRegistry {
    /// Register a running turn; the registration ends when the guard drops.
    pub(crate) fn register(self: &Arc<Self>, session_id: &str, cancel: TurnCancel) -> Registration {
        self.turns
            .lock()
            .expect("turn registry poisoned")
            .insert(session_id.to_owned(), cancel);
        Registration {
            registry: self.clone(),
            session_id: session_id.to_owned(),
        }
    }

    /// Cancel the session's turn if it runs here. Whether it does.
    pub(crate) fn cancel(&self, session_id: &str, reason: CancelReason) -> bool {
        match self
            .turns
            .lock()
            .expect("turn registry poisoned")
            .get(session_id)
        {
            Some(cancel) => {
                cancel.cancel(reason);
                true
            }
            None => false,
        }
    }
}

/// A running turn's registration.
pub(crate) struct Registration {
    registry: Arc<TurnRegistry>,
    session_id: String,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.registry
            .turns
            .lock()
            .expect("turn registry poisoned")
            .remove(&self.session_id);
    }
}

/// Where the other replicas' signals land on this one — handed to [`Relay::listen`].
#[derive(Clone)]
pub struct RelaySink {
    broker: Arc<InteractionBroker>,
    turns: Arc<TurnRegistry>,
    relay: Arc<dyn Relay>,
}

impl RelaySink {
    pub(crate) fn new(
        broker: Arc<InteractionBroker>,
        turns: Arc<TurnRegistry>,
        relay: Arc<dyn Relay>,
    ) -> Self {
        Self {
            broker,
            turns,
            relay,
        }
    }

    /// An answer was published for `interaction_id`: take it if the card is parked here.
    pub async fn answer_published(&self, interaction_id: &str) {
        let parked_here = self
            .broker
            .pending()
            .iter()
            .any(|pending| pending.id == interaction_id);
        if parked_here {
            self.collect(vec![interaction_id.to_owned()]).await;
        }
    }

    /// A cancel was published for `session_id`: stop the turn if it runs here.
    pub fn cancel_published(&self, session_id: &str) {
        self.turns.cancel(session_id, CancelReason::Cancelled);
    }

    /// After a (re)connect: collect the answers a connection gap may have missed.
    pub async fn resync(&self) {
        let parked: Vec<String> = self
            .broker
            .pending()
            .into_iter()
            .map(|pending| pending.id)
            .collect();
        if !parked.is_empty() {
            self.collect(parked).await;
        }
    }

    async fn collect(&self, interaction_ids: Vec<String>) {
        match self.relay.take_answers(&interaction_ids).await {
            Ok(answers) => {
                for answer in answers {
                    self.broker
                        .resolve(&answer.session_id, &answer.interaction_id, answer.answer);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "collecting relayed answers failed; the next signal or resync retries");
            }
        }
    }
}
