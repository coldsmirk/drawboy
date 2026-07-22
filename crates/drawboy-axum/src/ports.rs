//! The storage port traits this crate owns and `drawboy-postgres` (or any host data layer)
//! implements. Ports describe *capabilities*, not tables: the fenced-lease semantics live in
//! the trait contracts, and the kit's correctness depends on implementations honoring them
//! exactly — each method's docs state the invariant it must keep.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drawboy::MemorySettings;
use serde_json::Value;
use uuid::Uuid;

/// A storage failure. Deliberately one opaque display-ready message: the kit's retry policy
/// treats every store error as transient within its bounded windows (`with_lease_retry`, the
/// background commit replay), so a retryability taxonomy would buy nothing.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct StoreError(pub String);

/// One session row. `history` is the append-only transcript (rig message JSON — opaque to
/// storage, interpreted only by the drawboy core). Resource ids are opaque strings throughout
/// (PROTOCOL.md §2 id conventions); the fencing `turn_token` stays a [`Uuid`] — it is an
/// internal credential, never on the wire.
#[derive(Clone, Debug)]
pub struct SessionRecord {
    pub id: String,
    pub title: String,
    pub history: Value,
    /// The running turn's owner token — the stable fencing value every later write by that turn
    /// (lease renewal, checkpoint, the commit) matches on.
    pub turn_token: Option<Uuid>,
    /// The turn lease's expiry: in the future while a turn is running (heartbeat-renewed). Only
    /// the *claim* consults it — expiry is what frees a dead replica's sessions.
    pub locked_until: Option<DateTime<Utc>>,
    /// The client-minted id of the user message that opened the RUNNING turn; `None` for a
    /// message-less lease (manual compaction).
    pub turn_message_id: Option<String>,
    /// The id of the most recent user message durably committed into `history` — the
    /// send-reconciliation "delivered" verdict.
    pub last_message_id: Option<String>,
    /// Context occupancy (tokens) after the latest turn; `None` until a turn reports one.
    pub context_tokens: Option<i64>,
    /// The compaction memo standing in for `history[..summary_upto]`; `None` until a fold ran.
    pub summary: Option<String>,
    /// How many transcript messages the memo covers; the live context tail starts here.
    pub summary_upto: i64,
    /// The session's activated deferred tool groups (JSON array of group ids).
    pub active_tool_groups: Value,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The lean listing row (no history — it can be large).
#[derive(Clone, Debug, serde::Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One episodic-recall hit (title + memo search).
#[derive(Clone, Debug, serde::Serialize)]
pub struct SessionSearchHit {
    pub id: String,
    pub title: String,
    pub summary: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// What [`SessionStore::delete`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    Deleted,
    /// A live turn lease refused the delete (maps to 409).
    Locked,
    NotFound,
}

/// Everything a turn's single-exit commit writes (see [`SessionStore::complete`]).
#[derive(Clone, Debug)]
pub struct CompletedTurn {
    pub token: Uuid,
    pub history: Value,
    pub context_tokens: Option<i64>,
    pub summary: Option<String>,
    pub summary_upto: i64,
    pub active_tool_groups: Value,
}

/// Conversation persistence with the fenced turn lease. Every fenced write matches on the
/// caller-minted stable owner token; all lease timestamps come from the store's clock (the only
/// clock replicas share).
#[async_trait]
pub trait SessionStore: Send + Sync {
    /// Create a fresh session **already holding its turn lease** (claim-at-birth closes the
    /// create/claim race). `id` and `token` are caller-minted so the create is replayable: a
    /// create whose write landed but whose response was lost must be retryable verbatim —
    /// finding the existing row and verifying ownership by the token — instead of leaving an
    /// orphan session and minting another.
    async fn create(
        &self,
        id: &str,
        token: Uuid,
        title: &str,
        lease: std::time::Duration,
        message_id: &str,
    ) -> Result<SessionRecord, StoreError>;

    /// Atomically claim the session's turn lease: succeeds when no other turn holds it (expiry
    /// NULL or passed) — or when `token` already names the running turn (the replay path). The
    /// returned row IS the history read (one atomic statement — no follow-up read to fail after
    /// the claim landed). `None` = another turn is running, or the session is unknown.
    /// `message_id` is written unconditionally (`None` for a message-less lease) so a stale
    /// value can never masquerade as the current turn's.
    async fn claim(
        &self,
        id: &str,
        token: Uuid,
        lease: std::time::Duration,
        message_id: Option<&str>,
    ) -> Result<Option<SessionRecord>, StoreError>;

    /// Token-fenced lease extension — the heartbeat tick and the approval-time probe. `false` =
    /// the token no longer names the running turn (superseded, committed, or gone). Only the
    /// expiry moves; the token never changes, which is what makes a renewal safely retryable.
    async fn renew(
        &self,
        id: &str,
        token: Uuid,
        lease: std::time::Duration,
    ) -> Result<bool, StoreError>;

    /// Token-fenced mid-turn transcript write WITHOUT releasing the lease — the per-round /
    /// intent checkpoints, so an executed side effect survives a process death before the final
    /// commit. Must fold `turn_message_id` into `last_message_id` (every checkpointed payload
    /// begins with the turn's user message). `false` = superseded; the checkpoint is void.
    async fn checkpoint(&self, id: &str, history: Value, token: Uuid) -> Result<bool, StoreError>;

    /// Token-fenced commit-and-release in ONE atomic write: transcript, gauge, compaction
    /// watermark, sticky groups, `last_message_id` fold, then token + expiry cleared. Shared by
    /// every turn exit path so the lease can never outlive its turn. `false` = superseded — the
    /// turn's history is discarded rather than overwriting the successor's.
    async fn complete(&self, id: &str, turn: CompletedTurn) -> Result<bool, StoreError>;

    async fn get(&self, id: &str) -> Result<Option<SessionRecord>, StoreError>;

    /// Lean summaries, most recently active first.
    async fn list(&self) -> Result<Vec<SessionSummary>, StoreError>;

    /// Title + memo substring search (case-insensitive), newest activity first — the episodic-
    /// recall seam for a host `search_sessions` tool.
    async fn search(&self, query: &str, limit: u64) -> Result<Vec<SessionSearchHit>, StoreError>;

    /// Delete — but never out from under a live turn: fenced on the lease expiry exactly like a
    /// claim (a running turn's executing tools cannot be stopped by a delete, and destroying
    /// the row would erase the transcript their side effects commit into).
    async fn delete(&self, id: &str) -> Result<DeleteOutcome, StoreError>;
}

/// The assistant's provider-selection state: the global toggle and the active-provider pointer.
#[derive(Clone, Debug)]
pub struct AssistantState {
    pub enabled: bool,
    pub active_provider: Option<String>,
}

/// One stored provider configuration. `api_key` is stored as entered and never leaves the
/// server (reads carry only `has_api_key`).
#[derive(Clone, Debug)]
pub struct ProviderRecord {
    pub provider: String,
    pub api_key: String,
    pub model: String,
    pub base_url: String,
    pub context_window: Option<i32>,
    pub vision: bool,
}

/// One provider-row save. `api_key` is tri-state: `None` keeps the stored key (the client never
/// sees it), `Some("")` clears it, any other value sets it.
#[derive(Clone, Debug)]
pub struct ProviderUpdate {
    pub api_key: Option<String>,
    pub model: String,
    pub base_url: String,
    pub context_window: Option<i32>,
    pub vision: bool,
}

/// Provider configuration rows plus the selection state.
#[async_trait]
pub trait ProviderStore: Send + Sync {
    /// `None` = nothing was ever saved (the env bootstrap applies, fresh installs only). Once a
    /// state exists it is authoritative — read per use, never cached, so replicas never
    /// disagree and a settings save needs no propagation.
    async fn state(&self) -> Result<Option<AssistantState>, StoreError>;
    async fn set_enabled(&self, enabled: bool) -> Result<(), StoreError>;
    async fn set_active(&self, provider: Option<&str>) -> Result<(), StoreError>;
    async fn list(&self) -> Result<Vec<ProviderRecord>, StoreError>;
    async fn get(&self, provider: &str) -> Result<Option<ProviderRecord>, StoreError>;
    async fn put(
        &self,
        provider: &str,
        update: ProviderUpdate,
    ) -> Result<ProviderRecord, StoreError>;
    async fn delete(&self, provider: &str) -> Result<bool, StoreError>;
}

/// One durable memory entry as stored.
#[derive(Clone, Debug)]
pub struct MemoryRecord {
    pub id: String,
    /// `"platform"` or `"scoped"` (the [`drawboy::MemoryScope`] wire values).
    pub scope: String,
    pub scope_key: Option<String>,
    /// `"fact"` / `"preference"` / `"lesson"` (the [`drawboy::MemoryKind`] wire values).
    pub kind: String,
    pub content: String,
    /// The session whose turn wrote the entry (`None` for operator-created rows).
    pub source_session: Option<String>,
    pub disabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One new entry (caller-minted id, like every drawboy row).
#[derive(Clone, Debug)]
pub struct NewMemory {
    pub id: String,
    pub scope: String,
    pub scope_key: Option<String>,
    pub kind: String,
    pub content: String,
    pub source_session: Option<String>,
}

/// What a capped insert found.
#[derive(Clone, Debug)]
pub enum InsertOutcome {
    Inserted(MemoryRecord),
    /// The bucket already holds `count` enabled entries against a cap of `cap`; nothing was
    /// written.
    CapExceeded {
        count: u64,
        cap: u64,
    },
}

/// Durable cross-session memory: entries plus the policy object.
#[async_trait]
pub trait MemoryStore: Send + Sync {
    /// The stored [`MemorySettings`] policy; `None` = never saved (defaults apply).
    async fn policy(&self) -> Result<Option<MemorySettings>, StoreError>;
    async fn put_policy(&self, policy: &MemorySettings) -> Result<(), StoreError>;
    /// The entries one turn injects: every enabled platform entry, plus the given scope's
    /// enabled entries. Newest first — the renderer applies its own priority order and budget.
    async fn for_turn(&self, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError>;
    /// Every entry, disabled included (the management/audit view), optionally filtered.
    async fn list(
        &self,
        scope: Option<&str>,
        scope_key: Option<&str>,
    ) -> Result<Vec<MemoryRecord>, StoreError>;
    async fn get(&self, id: &str) -> Result<Option<MemoryRecord>, StoreError>;
    /// Count-then-insert with the bucket serialized (Postgres: a transaction-scoped advisory
    /// lock): two concurrent inserts must not both pass the cap. The cap counts *enabled*
    /// entries only.
    async fn insert(&self, entry: NewMemory, cap: u64) -> Result<InsertOutcome, StoreError>;
    /// Replace the mutable fields wholesale (the operator's explicit full-field edit;
    /// re-enabling past the cap is their explicit choice — the cap gates growth, not
    /// restoration). `None` = no such entry.
    async fn update(
        &self,
        id: &str,
        kind: &str,
        content: &str,
        disabled: bool,
    ) -> Result<Option<MemoryRecord>, StoreError>;
    async fn delete(&self, id: &str) -> Result<bool, StoreError>;
}

/// Cross-replica interaction-answer delivery: an answer `POST` may land on any replica behind a
/// load balancer, while the parked tool lives in the memory of the one running the turn. The
/// receiving replica resolves its local broker first; only a miss reaches [`Self::broadcast`].
/// Delivery is best-effort by design — resolution stays idempotent, and an unknown id relays
/// into silence (exactly what a double-click needs).
#[async_trait]
pub trait InteractionRelay: Send + Sync {
    async fn broadcast(&self, id: &str, response: &Value) -> Result<(), StoreError>;
}

/// The single-replica default: an answer that resolved nothing locally is stale by definition —
/// there is no other replica to hold the park — so broadcasting is a successful no-op.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullRelay;

#[async_trait]
impl InteractionRelay for NullRelay {
    async fn broadcast(&self, _id: &str, _response: &Value) -> Result<(), StoreError> {
        Ok(())
    }
}
