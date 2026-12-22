//! Cross-replica signals: interaction answers and turn cancels.
//!
//! A parked interaction (an approval or question card) lives in the memory of the replica
//! running the turn, while its answer may land on any replica behind the load balancer. The
//! receiving replica resolves its own broker first; otherwise it publishes the answer — durably,
//! so a listener that reconnects can still collect it — and the holding replica's listener
//! resolves it. A cancel travels the same way (and durably through the session row, which the
//! turn's heartbeat reads).

use async_trait::async_trait;
use drawboy::InteractionAnswer;

use super::StoreError;
use crate::runtime::RelaySink;

/// An answer on its way to the replica holding the park.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayedAnswer {
    pub session_id: String,
    pub interaction_id: String,
    pub answer: InteractionAnswer,
}

/// What publishing found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Published {
    /// Handed to the other replicas.
    Relayed,
    /// There are no other replicas: a signal nobody here could take is stale.
    NoReplicas,
}

/// Cross-replica delivery.
#[async_trait]
pub trait Relay: Send + Sync + 'static {
    /// Record `answer` durably and notify the replicas.
    async fn publish_answer(&self, answer: &RelayedAnswer) -> Result<Published, StoreError>;

    /// Take the recorded answers for these interactions (each is taken at most once).
    async fn take_answers(
        &self,
        interaction_ids: &[String],
    ) -> Result<Vec<RelayedAnswer>, StoreError>;

    /// Notify the replicas that the session's turn `message_id` started should stop.
    async fn publish_cancel(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<Published, StoreError>;

    /// Start delivering the other replicas' signals to this replica's `sink` (called once, as
    /// its first turn starts, inside a Tokio runtime). After every (re)connect the listener calls
    /// [`RelaySink::resync`], which collects what a connection gap may have missed. (The runtime
    /// also collects the parked cards' answers at every
    /// [`LeaseConfig::renew_every`](crate::LeaseConfig::renew_every): a signal is a wakeup, never
    /// the only chance to deliver an answer.) A listener that holds anything stops once
    /// [`RelaySink::closed`] resolves — the assistant shut down.
    fn listen(&self, sink: RelaySink);
}

/// The single-replica relay: every park is local, so there is nobody to relay to.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalRelay;

#[async_trait]
impl Relay for LocalRelay {
    async fn publish_answer(&self, _answer: &RelayedAnswer) -> Result<Published, StoreError> {
        Ok(Published::NoReplicas)
    }

    async fn take_answers(
        &self,
        _interaction_ids: &[String],
    ) -> Result<Vec<RelayedAnswer>, StoreError> {
        Ok(Vec::new())
    }

    async fn publish_cancel(
        &self,
        _session_id: &str,
        _message_id: &str,
    ) -> Result<Published, StoreError> {
        Ok(Published::NoReplicas)
    }

    fn listen(&self, _sink: RelaySink) {}
}
