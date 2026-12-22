//! Conversation persistence with the fenced turn lease.
//!
//! A session is metadata, a run of transcript entries (positions 0, 1, …), and an append-only
//! run of fold records. One turn at a time holds the session's lease, named by an owner token the
//! turn mints; every write the turn makes is fenced on that token, and the lease expires on the
//! store's clock — the only clock replicas share — unless renewed, which is what frees a dead
//! replica's sessions without a reaper.
//!
//! Entries only ever change at and after the running turn's base (its first position): earlier
//! turns are immutable. The turn's checkpoints are part of the transcript the moment they land —
//! if its replica dies, the next turn starts after them (each is coherent by construction: every
//! call it records has a result). A running turn also records the card it waits on, so an
//! answer is judged against the same card on every replica.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drawboy::{Interaction, Occupancy, StoredEntry, StoredFold};
use uuid::Uuid;

use super::StoreError;
use crate::principal::Principal;

/// A held turn lease: the session, and the running turn's owner token — the stable fence every
/// write by that turn matches on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub session_id: String,
    pub token: Uuid,
}

/// A fresh session, created already holding its turn lease (claim-at-birth closes the
/// create/claim race).
#[derive(Clone, Debug)]
pub struct NewSession {
    /// Caller-minted, so a create whose response was lost is replayable verbatim.
    pub id: String,
    pub owner: Principal,
    /// `None` where the first message gave none.
    pub title: Option<String>,
    pub token: Uuid,
    pub lease: Duration,
    /// The client-minted id of the user message opening the first turn.
    pub message_id: String,
}

/// A request for a session's turn lease.
#[derive(Clone, Debug)]
pub struct ClaimRequest {
    pub session_id: String,
    pub owner: Principal,
    pub token: Uuid,
    pub lease: Duration,
    /// The message opening the turn (`None` for a message-less lease: a manual compaction).
    pub message_id: Option<String>,
}

/// One fold as the store keeps it: the record's seam and watermark (the store orders and
/// filters by them) beside the encoded record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldRow {
    /// The display position of the fold's seam.
    pub at: u32,
    /// The fold's watermark: the entries before it are folded.
    pub upto: u32,
    pub record: StoredFold,
}

/// A session's metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMeta {
    pub id: String,
    pub owner: Principal,
    /// `None` where the first message gave none.
    pub title: Option<String>,
    /// The transcript's entry count — the next turn's first position (a running turn's
    /// checkpointed entries included).
    pub length: u32,
    /// Context occupancy after the latest turn, when known.
    pub occupancy: Option<Occupancy>,
    /// The session's loaded tool groups.
    pub active_groups: Vec<String>,
    /// Whether a turn holds the lease right now (by the store's clock).
    pub turn_active: bool,
    /// The message that opened the running turn (`None` when no turn runs, and for a
    /// message-less lease).
    pub turn_message_id: Option<String>,
    /// The most recent user message durably recorded — the send-reconciliation verdict.
    pub last_message_id: Option<String>,
    /// The card the running turn waits on ([`SessionStore::park`]); `None` when no turn runs.
    pub parked: Option<Interaction>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// What a claim reads under the lease it took: everything a turn starts from.
#[derive(Clone, Debug)]
pub struct SessionStart {
    pub meta: SessionMeta,
    /// The latest fold, if the session was ever compacted.
    pub fold: Option<FoldRow>,
    /// The entries from the latest fold's watermark on (from 0 without a fold).
    pub tail: Vec<StoredEntry>,
}

/// What a claim found.
#[derive(Clone, Debug)]
pub enum ClaimOutcome {
    Claimed(Box<SessionStart>),
    /// Another turn holds the lease.
    Busy,
    /// The owner has no such session.
    NotFound,
}

/// A lease write's verdict on the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseStatus {
    /// The token holds the lease.
    Held,
    /// The token holds the lease, and a cancel was requested against the turn.
    CancelRequested,
    /// The token no longer holds the lease: another turn claimed the session after missed
    /// renewals (or the session is gone). Nothing was written.
    Lost,
}

/// Everything a turn's commit writes (see [`SessionStore::complete`]).
#[derive(Clone, Debug)]
pub struct TurnCommit {
    /// The turn's first position: the session's length when the turn claimed it.
    pub base: u32,
    /// The turn's entries (they replace whatever the turn checkpointed).
    pub entries: Vec<StoredEntry>,
    /// The folds made during the turn, in order.
    pub folds: Vec<FoldRow>,
    pub occupancy: Option<Occupancy>,
    pub active_groups: Vec<String>,
}

/// What a commit found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompleteOutcome {
    /// The commit landed and the lease is released.
    Committed,
    /// This token's commit had already landed (a retried commit whose first response was lost).
    AlreadyCommitted,
    /// Another turn owns the session; nothing was written.
    Superseded,
}

/// A position in the session list: sessions strictly after it (most recently active first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCursor {
    pub updated_at: DateTime<Utc>,
    pub id: String,
}

/// One session in a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub title: Option<String>,
    pub turn_active: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A session read (see [`SessionStore::read`]).
#[derive(Clone, Debug)]
pub struct SessionRead {
    pub meta: SessionMeta,
    /// The entries from the requested position on (a running turn's checkpointed ones
    /// included).
    pub entries: Vec<StoredEntry>,
    /// The folds seamed at or after the requested position, in order.
    pub folds: Vec<FoldRow>,
}

/// One search hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSearchHit {
    pub id: String,
    pub title: Option<String>,
    /// The latest fold's memo, when there is one.
    pub memo: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// What a delete found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    /// A live turn lease refused the delete: its executing tools cannot be stopped by it, and
    /// the transcript their side effects commit into must survive.
    Busy,
    NotFound,
}

/// What a cancel request found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    /// Recorded against the running turn.
    Requested,
    /// The turn named does not run (it ended, or another one runs now).
    Idle,
    NotFound,
}

/// Conversation persistence with the fenced turn lease.
#[async_trait]
pub trait SessionStore: Send + Sync {
    /// Create a session holding its turn lease. Replayable: a create whose write landed is
    /// found by its id and verified by its token (the same token → the same answer). `None`
    /// when the id is taken — by another create, or another owner.
    async fn create(&self, session: &NewSession) -> Result<Option<SessionMeta>, StoreError>;

    /// Claim the session's turn lease: granted when no live lease is held, or when the token
    /// already holds it (the replay path). The claim and the read it returns are one atomic
    /// step. Writes `message_id` unconditionally and clears a pending cancel request and a parked
    /// card (they were the previous turn's).
    async fn claim(&self, request: &ClaimRequest) -> Result<ClaimOutcome, StoreError>;

    /// Extend the lease to `duration` from now — the heartbeat, and the re-arm before an
    /// approved tool runs. Only the expiry moves (the token never changes, so a renewal is
    /// safely retried).
    async fn renew(&self, lease: &Lease, duration: Duration) -> Result<LeaseStatus, StoreError>;

    /// Record the running turn's entries so far without releasing the lease: the entries from
    /// `base` on are replaced by `entries` (each checkpoint supersedes the turn's previous one;
    /// the length becomes `base + entries.len()`), and — the turn's user message being the
    /// first of them — the turn's message id becomes `last_message_id`.
    async fn checkpoint(
        &self,
        lease: &Lease,
        base: u32,
        entries: &[StoredEntry],
    ) -> Result<LeaseStatus, StoreError>;

    /// Record the card the running turn waits on, whole — `None`: it waits on none — without
    /// touching anything else. The turn writes it before it announces the card, so an answer
    /// landing on any replica is judged against it ([`SessionMeta::parked`]); a claim, a commit, and a
    /// release clear it.
    async fn park(
        &self,
        lease: &Lease,
        interaction: Option<&Interaction>,
    ) -> Result<LeaseStatus, StoreError>;

    /// Commit the turn and release the lease in one atomic write: the entries from `base` on
    /// replaced by the final ones, the folds appended, length, occupancy, and tool groups
    /// updated, the turn's message id folded into `last_message_id` when the commit records
    /// entries, the lease, the parked card, and any cancel request cleared, and the token
    /// remembered as the last committed one.
    async fn complete(
        &self,
        lease: &Lease,
        commit: &TurnCommit,
    ) -> Result<CompleteOutcome, StoreError>;

    /// Release the lease without writing anything else: the entries stay as the turn's last
    /// checkpoint left them (a turn refused after its claim, or one whose commit cannot land); the
    /// parked card is cleared. A session in which nothing was ever recorded is removed: it was
    /// created for the turn refused, and no conversation began. `Lost` when the token no longer
    /// holds it.
    async fn release(&self, lease: &Lease) -> Result<LeaseStatus, StoreError>;

    /// Ask the running turn to stop — only when it is the turn `message_id` started, so a late
    /// request never stops its successor; it learns at its next renewal.
    async fn request_cancel(
        &self,
        owner: &Principal,
        session_id: &str,
        message_id: &str,
    ) -> Result<CancelOutcome, StoreError>;

    /// A session's metadata. `None` when the owner has no such session.
    async fn meta(
        &self,
        owner: &Principal,
        session_id: &str,
    ) -> Result<Option<SessionMeta>, StoreError>;

    /// A session's metadata, its entries from `since` on, and its folds seamed at or after
    /// `since`. `None` when the owner has no such session.
    async fn read(
        &self,
        owner: &Principal,
        session_id: &str,
        since: u32,
    ) -> Result<Option<SessionRead>, StoreError>;

    /// The owner's sessions, most recently active first, strictly after `cursor`.
    async fn list(
        &self,
        owner: &Principal,
        cursor: Option<&SessionCursor>,
        limit: u32,
    ) -> Result<Vec<SessionSummary>, StoreError>;

    /// The owner's sessions whose title or latest memo contains `query` (case-insensitive),
    /// most recently active first.
    async fn search(
        &self,
        owner: &Principal,
        query: &str,
        limit: u32,
    ) -> Result<Vec<SessionSearchHit>, StoreError>;

    /// Delete a session — never out from under a live turn.
    async fn delete(
        &self,
        owner: &Principal,
        session_id: &str,
    ) -> Result<DeleteOutcome, StoreError>;
}
