//! A turn's durable moments, written under its lease: the engine's checkpoints and lease
//! re-arms, and the heartbeat that keeps a running turn's lease alive.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use drawboy::{
    CancelReason, Entry, Interaction, JournalOutcome, StoredEntry, TurnCancel, TurnJournal,
    encode_entries,
};

use crate::runtime::LeaseConfig;
use crate::store::{Lease, LeaseStatus, SessionStore, StoreError, with_retry};

/// The engine's journal over the session store.
pub(crate) struct StoreJournal {
    store: Arc<dyn SessionStore>,
    lease: Lease,
    base: u32,
    duration: Duration,
    cancel: TurnCancel,
    /// The last checkpoint that landed: what the turn's transcript holds right now.
    last: Mutex<Vec<StoredEntry>>,
}

impl StoreJournal {
    pub(crate) fn new(
        store: Arc<dyn SessionStore>,
        lease: Lease,
        base: u32,
        duration: Duration,
        cancel: TurnCancel,
    ) -> Self {
        Self {
            store,
            lease,
            base,
            duration,
            cancel,
            last: Mutex::new(Vec::new()),
        }
    }

    /// The entries the last landed checkpoint recorded.
    pub(crate) fn last_checkpoint(&self) -> Vec<StoredEntry> {
        self.last.lock().expect("journal poisoned").clone()
    }

    /// What a lease write means for the turn.
    fn verdict(&self, status: Result<LeaseStatus, StoreError>, write: &str) -> JournalOutcome {
        match status {
            Ok(LeaseStatus::Held) => JournalOutcome::Recorded,
            Ok(LeaseStatus::CancelRequested) => {
                self.cancel.cancel(CancelReason::Cancelled);
                JournalOutcome::Recorded
            }
            Ok(LeaseStatus::Lost) => {
                tracing::warn!(session_id = %self.lease.session_id, write, "the turn lost its lease to a successor");
                JournalOutcome::Superseded
            }
            Err(error) => {
                tracing::error!(session_id = %self.lease.session_id, write, %error, "a turn's lease write failed");
                JournalOutcome::Unavailable
            }
        }
    }
}

#[async_trait]
impl TurnJournal for StoreJournal {
    async fn checkpoint(&self, entries: &[Entry]) -> JournalOutcome {
        let stored = encode_entries(entries);
        let status = with_retry(|| self.store.checkpoint(&self.lease, self.base, &stored)).await;
        let outcome = self.verdict(status, "checkpoint");
        if outcome == JournalOutcome::Recorded {
            *self.last.lock().expect("journal poisoned") = stored;
        }
        outcome
    }

    async fn renew_lease(&self) -> JournalOutcome {
        let status = with_retry(|| self.store.renew(&self.lease, self.duration)).await;
        self.verdict(status, "renewal")
    }

    async fn parked(&self, interaction: Option<&Interaction>) -> JournalOutcome {
        let status = with_retry(|| self.store.park(&self.lease, interaction)).await;
        self.verdict(status, "park")
    }
}

/// Keep a running turn's lease alive: a renewal every `renew_every` for as long as the turn
/// runs. A requested cancel stops the turn; a lost lease stops it for good (a successor owns the
/// session); a failed renewal is retried on the next tick — the lease has slack for several.
pub(crate) async fn heartbeat(
    store: Arc<dyn SessionStore>,
    lease: Lease,
    config: LeaseConfig,
    cancel: TurnCancel,
) {
    loop {
        tokio::time::sleep(config.renew_every.max(Duration::from_millis(1))).await;
        match store.renew(&lease, config.duration).await {
            Ok(LeaseStatus::Held) => {}
            Ok(LeaseStatus::CancelRequested) => cancel.cancel(CancelReason::Cancelled),
            Ok(LeaseStatus::Lost) => {
                tracing::warn!(session_id = %lease.session_id, "the turn lost its lease to a successor; stopping it");
                cancel.cancel(CancelReason::Superseded);
                return;
            }
            Err(error) => {
                tracing::warn!(session_id = %lease.session_id, %error, "a lease renewal failed; the next tick retries");
            }
        }
    }
}

/// Aborts the task when dropped — the heartbeat dies with its turn, a panicking one included (a
/// detached heartbeat would keep a turnless lease alive).
pub(crate) struct AbortOnDrop(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
