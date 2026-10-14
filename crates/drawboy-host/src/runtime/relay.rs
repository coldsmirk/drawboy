//! This replica's side of the relay: the turns it runs, and where the other replicas' signals
//! land.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use drawboy::{CancelReason, InteractionBroker, Resolution, TurnCancel};
use tokio_util::sync::CancellationToken;

use crate::store::Relay;

/// One running turn: the message that started it, and its cancel.
struct Running {
    /// Which registration holds the entry (a successor's replaces it, and must survive the
    /// predecessor's guard).
    registration: u64,
    message_id: String,
    cancel: TurnCancel,
}

/// The turns this replica runs, by session — what a cancel finds.
#[derive(Default)]
pub(crate) struct TurnRegistry {
    turns: Mutex<HashMap<String, Running>>,
    next: AtomicU64,
}

impl TurnRegistry {
    /// Register the turn `message_id` started; the registration ends when the guard drops.
    pub(crate) fn register(
        self: &Arc<Self>,
        session_id: &str,
        message_id: &str,
        cancel: TurnCancel,
    ) -> Registration {
        let registration = self.next.fetch_add(1, Ordering::Relaxed);
        self.turns.lock().expect("turn registry poisoned").insert(
            session_id.to_owned(),
            Running {
                registration,
                message_id: message_id.to_owned(),
                cancel,
            },
        );
        Registration {
            registry: self.clone(),
            session_id: session_id.to_owned(),
            registration,
        }
    }

    /// Cancel the session's turn `message_id` started, if it runs here. Whether it does.
    pub(crate) fn cancel(&self, session_id: &str, message_id: &str, reason: CancelReason) -> bool {
        match self
            .turns
            .lock()
            .expect("turn registry poisoned")
            .get(session_id)
            .filter(|running| running.message_id == message_id)
        {
            Some(running) => {
                running.cancel.cancel(reason);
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
    registration: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut turns = self.registry.turns.lock().expect("turn registry poisoned");
        if turns
            .get(&self.session_id)
            .is_some_and(|running| running.registration == self.registration)
        {
            turns.remove(&self.session_id);
        }
    }
}

/// Where the other replicas' signals land on this one — handed to [`Relay::listen`].
#[derive(Clone)]
pub struct RelaySink {
    broker: Arc<InteractionBroker>,
    turns: Arc<TurnRegistry>,
    relay: Arc<dyn Relay>,
    shutdown: CancellationToken,
}

impl RelaySink {
    pub(crate) fn new(
        broker: Arc<InteractionBroker>,
        turns: Arc<TurnRegistry>,
        relay: Arc<dyn Relay>,
        shutdown: CancellationToken,
    ) -> Self {
        Self {
            broker,
            turns,
            relay,
            shutdown,
        }
    }

    /// Resolves once the assistant shuts down: a listener stops listening then, and lets go of
    /// what it held (a database connection, a subscription).
    pub async fn closed(&self) {
        self.shutdown.cancelled().await;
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

    /// A cancel was published for the session's turn `message_id` started: stop it if it runs
    /// here.
    pub fn cancel_published(&self, session_id: &str, message_id: &str) {
        self.turns
            .cancel(session_id, message_id, CancelReason::Cancelled);
    }

    /// Collect the answers recorded for every card parked here: after a (re)connect — a
    /// connection gap may have missed their signals — and at every lease-renewal interval while
    /// cards wait (a signal is a wakeup, never the only chance to deliver an answer).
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
                    let resolution = self.broker.resolve(
                        &answer.session_id,
                        &answer.interaction_id,
                        answer.answer,
                    );
                    // Checked against the journaled card before it was relayed: only a card that
                    // stopped waiting in between refuses it.
                    if resolution != Resolution::Delivered {
                        tracing::warn!(session_id = %answer.session_id, interaction_id = %answer.interaction_id, ?resolution, "a relayed answer found no card waiting for it");
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, "collecting relayed answers failed; the next resync retries");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_ending_leaves_its_successors_registration() {
        let registry = Arc::new(TurnRegistry::default());
        let first = TurnCancel::new();
        let next = TurnCancel::new();
        let ending = registry.register("s1", "m1", first.clone());
        // The next turn registers before the first one's guard drops (its lease was released
        // first); the first one's cleanup must not take the next one's entry.
        let _running = registry.register("s1", "m2", next.clone());
        drop(ending);
        assert!(!registry.cancel("s1", "m1", CancelReason::Cancelled));
        assert!(first.reason().is_none());
        assert!(registry.cancel("s1", "m2", CancelReason::Cancelled));
        assert_eq!(next.reason(), Some(CancelReason::Cancelled));
    }
}
