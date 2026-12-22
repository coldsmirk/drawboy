//! The storage ports a deployment implements (`drawboy-postgres` ships them for Postgres; the
//! `in-memory` feature ships honest single-process ones). Ports describe capabilities, not
//! tables: each method's docs state the invariant an implementation must keep, and the
//! conformance suite (feature `conformance`) checks them against any implementation.
//!
//! What a store answers with ([`ClaimOutcome`], [`LeaseStatus`], [`CompleteOutcome`], [`PutOutcome`],
//! [`InsertOutcome`], …) and what it is asked ([`KeyUpdate`]) are closed sets, on purpose: the runtime
//! decides by each of them, so one more is a change to the port, which every store and every reader
//! has to answer for. Why a store failed ([`StoreError`]) may grow.

mod memories;
mod providers;
mod relay;
mod sessions;
mod usage;

use std::time::Duration;

pub use memories::{InsertOutcome, MemoryRecord, MemoryStore, NewMemory};
pub use providers::{
    Adoption, AssistantState, KeyUpdate, MeasuredModel, OfferedModel, ProviderConfig,
    ProviderStore, ProviderUpdate, PutOutcome,
};
pub use relay::{LocalRelay, Published, Relay, RelayedAnswer};
pub use sessions::{
    CancelOutcome, ClaimOutcome, ClaimRequest, CompleteOutcome, DeleteOutcome, FoldRow, Lease,
    LeaseStatus, NewSession, SessionCursor, SessionMeta, SessionRead, SessionSearchHit,
    SessionStart, SessionStore, SessionSummary, TurnCommit,
};
pub use usage::{NoUsage, UsageRecord, UsageRecorder};

/// A storage failure, classified by what retrying can do about it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The store could not serve the request right now (unreachable, timed out, overloaded, a
    /// serialization conflict): the same request may succeed later.
    #[error("storage is temporarily unavailable: {0}")]
    Transient(String),
    /// The store refused the request itself (a constraint, malformed data): repeating it cannot
    /// succeed.
    #[error("storage refused the request: {0}")]
    Permanent(String),
}

impl StoreError {
    pub fn is_transient(&self) -> bool {
        matches!(self, StoreError::Transient(_))
    }
}

/// Run a store write, retrying transient failures a bounded number of times. Only for writes
/// that are idempotent under a stable identity (a lease token, a caller-minted id): a write whose
/// response was lost is simply sent again.
pub(crate) async fn with_retry<T, F, Fut>(mut write: F) -> Result<T, StoreError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, StoreError>>,
{
    const ATTEMPTS: u32 = 3;
    const BASE_DELAY: Duration = Duration::from_millis(250);
    let mut attempt = 1;
    loop {
        match write().await {
            Err(error) if error.is_transient() && attempt < ATTEMPTS => {
                tracing::warn!(%error, attempt, "store write failed transiently; retrying");
                tokio::time::sleep(BASE_DELAY * attempt).await;
                attempt += 1;
            }
            outcome => return outcome,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_transient_failures_are_retried() {
        let calls = AtomicU32::new(0);
        let outcome: Result<(), StoreError> = with_retry(|| async {
            calls.fetch_add(1, Ordering::SeqCst);
            Err(StoreError::Permanent("constraint".into()))
        })
        .await;
        assert!(outcome.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let calls = AtomicU32::new(0);
        let outcome = with_retry(|| async {
            if calls.fetch_add(1, Ordering::SeqCst) < 2 {
                Err(StoreError::Transient("down".into()))
            } else {
                Ok(7)
            }
        })
        .await;
        assert_eq!(outcome, Ok(7));
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        let outcome: Result<(), StoreError> =
            with_retry(|| async { Err(StoreError::Transient("down".into())) }).await;
        assert!(outcome.unwrap_err().is_transient());
    }
}
