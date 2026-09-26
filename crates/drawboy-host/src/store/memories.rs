//! Durable cross-session memory: entries plus the policy object.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drawboy::{MemoryKind, MemoryScope, MemorySettings};

use super::StoreError;

/// One memory entry as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryRecord {
    pub id: String,
    pub scope: MemoryScope,
    /// The owning scope of a [`MemoryScope::Scoped`] entry; `None` for a platform entry.
    pub scope_key: Option<String>,
    pub kind: MemoryKind,
    pub content: String,
    /// The session whose turn wrote the entry (`None` for an operator's entry).
    pub source_session: Option<String>,
    pub disabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One new entry (caller-minted id).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMemory {
    pub id: String,
    pub scope: MemoryScope,
    pub scope_key: Option<String>,
    pub kind: MemoryKind,
    pub content: String,
    pub source_session: Option<String>,
}

/// What a capped insert found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InsertOutcome {
    Inserted(MemoryRecord),
    /// The bucket already holds `count` enabled entries against a cap of `cap`; nothing was
    /// written.
    CapExceeded {
        count: u64,
        cap: u64,
    },
}

/// Durable memory entries and their policy.
#[async_trait]
pub trait MemoryStore: Send + Sync {
    /// The stored policy; `None` when never saved (the defaults apply).
    async fn policy(&self) -> Result<Option<MemorySettings>, StoreError>;
    async fn put_policy(&self, policy: &MemorySettings) -> Result<(), StoreError>;
    /// The entries one turn injects: every enabled platform entry, plus the enabled entries of
    /// `scope_key`'s bucket. Newest first.
    async fn for_turn(&self, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError>;
    /// Every entry, disabled included (the management view), optionally filtered; newest first.
    async fn list(
        &self,
        scope: Option<MemoryScope>,
        scope_key: Option<&str>,
    ) -> Result<Vec<MemoryRecord>, StoreError>;
    async fn get(&self, id: &str) -> Result<Option<MemoryRecord>, StoreError>;
    /// Count-then-insert with the bucket serialized: two concurrent inserts must not both pass
    /// the cap. The cap counts enabled entries only.
    async fn insert(&self, entry: &NewMemory, cap: u64) -> Result<InsertOutcome, StoreError>;
    /// Replace the mutable fields (re-enabling past the cap is the operator's explicit choice —
    /// the cap gates growth, not restoration). `None` when there is no such entry.
    async fn update(
        &self,
        id: &str,
        kind: MemoryKind,
        content: &str,
        disabled: bool,
    ) -> Result<Option<MemoryRecord>, StoreError>;
    async fn delete(&self, id: &str) -> Result<bool, StoreError>;
}
