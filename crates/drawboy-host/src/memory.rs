//! Durable memory: the operator's policy, the entries, and the tools a turn may write with.
//!
//! One validation and cap path serves every write — the operator's through the management API
//! and the model's through [`Remember`] — so the two cannot drift. The tools bind to their
//! turn's policy snapshot and host-resolved scope key: what they enforce is exactly what the
//! turn's injected `<memory>` block reflected, and the model never names a scope key —
//! a scoped entry lands in the turn's own scope or nowhere.

use std::sync::Arc;

use async_trait::async_trait;
use drawboy::{
    MEMORY_BLOCK_TERMINATOR, MemoryEntry, MemoryKind, MemoryScope, MemorySettings, Tool,
    ToolContext, ToolEffect, ToolError, ToolOutput, memory_document,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::host::TurnContext;
use crate::refusal::HostRefusal;
use crate::store::{InsertOutcome, MemoryRecord, MemoryStore, NewMemory, StoreError};

/// The scopes a host keeps memory by, beside the global one: a workspace, a tenant, a project. The
/// host names them and judges their names; drawboy keeps entries by them and never reads one.
#[async_trait]
pub trait MemoryScopes: Send + Sync + 'static {
    /// The key of the scope `turn` reads and writes beside the global entries, if it has one.
    async fn scope_of(&self, turn: &TurnContext) -> Result<Option<String>, HostRefusal>;

    /// Refuse a `key` that names none of the host's scopes ([`HostRefusal::invalid`]), in words for
    /// the operator who typed it: asked before an entry is kept under it.
    async fn check_scope(&self, key: &str) -> Result<(), HostRefusal>;
}

/// A new entry.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MemoryDraft {
    pub scope: MemoryScope,
    /// Required for a scoped entry, refused for a global one.
    pub scope_key: Option<String>,
    pub kind: MemoryKind,
    pub content: String,
}

impl MemoryDraft {
    /// An entry every conversation reads.
    pub fn global(kind: MemoryKind, content: impl Into<String>) -> Self {
        Self {
            scope: MemoryScope::Global,
            scope_key: None,
            kind,
            content: content.into(),
        }
    }

    /// An entry the conversations of the host's scope `key` read.
    pub fn scoped(key: impl Into<String>, kind: MemoryKind, content: impl Into<String>) -> Self {
        Self {
            scope: MemoryScope::Scoped,
            scope_key: Some(key.into()),
            kind,
            content: content.into(),
        }
    }
}

/// Why a memory write was refused.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MemoryError {
    /// The write itself is wrong; the message is display-ready.
    #[error("{0}")]
    Invalid(String),
    /// The bucket is full (enabled entries at the cap); nothing was written.
    #[error("this scope already holds {count}/{cap} enabled entries")]
    CapExceeded { count: u64, cap: u64 },
    #[error("no such memory entry")]
    NotFound,
    /// The host refuses the entry's scope, or failed to judge it ([`MemoryScopes::check_scope`]).
    #[error("{0}")]
    Host(HostRefusal),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Durable memory.
#[derive(Clone)]
pub struct MemoryService {
    store: Arc<dyn MemoryStore>,
    /// `None`: the host keeps memory by no scope, and every entry is global.
    scopes: Option<Arc<dyn MemoryScopes>>,
}

impl MemoryService {
    pub(crate) fn new(store: Arc<dyn MemoryStore>, scopes: Option<Arc<dyn MemoryScopes>>) -> Self {
        Self { store, scopes }
    }

    /// The policy in force: the stored one with out-of-range values repaired (a hand-edited row
    /// must never break a turn), or the defaults when none was saved.
    pub async fn policy(&self) -> Result<MemorySettings, StoreError> {
        Ok(self
            .store
            .policy()
            .await?
            .map(MemorySettings::clamped)
            .unwrap_or_default())
    }

    /// Save the policy — validated, not clamped: an explicit save deserves an explicit verdict.
    pub async fn put_policy(&self, policy: MemorySettings) -> Result<MemorySettings, MemoryError> {
        policy
            .validate()
            .map_err(|error| MemoryError::Invalid(error.to_string()))?;
        self.store.put_policy(&policy).await?;
        Ok(policy)
    }

    /// Every entry, disabled included (the management and audit view), newest first.
    pub async fn list(
        &self,
        scope: Option<MemoryScope>,
        scope_key: Option<&str>,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        self.store.list(scope, scope_key).await
    }

    /// An operator's entry.
    pub async fn create(&self, draft: MemoryDraft) -> Result<MemoryRecord, MemoryError> {
        let policy = self.policy().await?;
        self.insert(draft, None, &policy).await
    }

    /// The operator's edit: kind, content, and the disabled switch. Scope and scope key are the
    /// entry's identity and never move.
    pub async fn update(
        &self,
        id: &str,
        kind: MemoryKind,
        content: &str,
        disabled: bool,
    ) -> Result<MemoryRecord, MemoryError> {
        let policy = self.policy().await?;
        let content = checked_content(content, &policy)?;
        self.store
            .update(id, kind, &content, disabled)
            .await?
            .ok_or(MemoryError::NotFound)
    }

    /// The hard delete (the model's `forget_memory` only disables; removal for good is the
    /// operator's call).
    pub async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        self.store.delete(id).await
    }

    /// One turn's memory: its tools, bound to its scope and to the policy as it stands, and the
    /// rendered block. Fails closed — the feature writes persistent state, so a store hiccup must
    /// not resurrect it when the operator may have switched it off; it costs the turn its memory,
    /// never the turn. What the host's scopes refuse is the host's word on the turn.
    pub(crate) async fn for_turn(
        &self,
        turn: &TurnContext,
    ) -> Result<(MemoryTools, Option<String>), HostRefusal> {
        let scope_key = match &self.scopes {
            Some(scopes) => scopes.scope_of(turn).await?,
            None => None,
        };
        let (policy, document) = self.document(scope_key.as_deref()).await;
        let tools = MemoryTools {
            service: Some(self.clone()),
            policy,
            scope_key,
            session_id: turn.session_id().to_owned(),
        };
        Ok((tools, document))
    }

    /// The policy in force and the block a turn of the scope `scope_key` reads.
    async fn document(&self, scope_key: Option<&str>) -> (MemorySettings, Option<String>) {
        let policy = match self.policy().await {
            Ok(policy) => policy,
            Err(error) => {
                tracing::warn!(%error, "memory policy read failed; running the turn without memory");
                return (
                    MemorySettings {
                        enabled: false,
                        ..MemorySettings::default()
                    },
                    None,
                );
            }
        };
        if !policy.enabled {
            return (policy, None);
        }
        let document = match self.store.for_turn(scope_key).await {
            Ok(records) => {
                let entries: Vec<MemoryEntry> = records
                    .into_iter()
                    .map(|record| MemoryEntry {
                        id: record.id,
                        scope: record.scope,
                        scope_key: record.scope_key,
                        kind: record.kind,
                        content: record.content,
                    })
                    .collect();
                memory_document(&entries, policy.inject_budget_bytes as usize)
            }
            Err(error) => {
                tracing::warn!(%error, "memory read failed; running the turn without it");
                None
            }
        };
        (policy, document)
    }

    /// Whether the host knows the scope `key`.
    async fn check_scope(&self, key: &str) -> Result<(), MemoryError> {
        let Some(scopes) = &self.scopes else {
            return Err(MemoryError::Invalid(
                "no scopes are set up here: an entry is global".to_owned(),
            ));
        };
        scopes.check_scope(key).await.map_err(|refusal| {
            if let Some(error) = refusal.fault() {
                tracing::error!(error, "the host failed to judge a memory scope");
            }
            MemoryError::Host(refusal)
        })
    }

    /// The one create path: validation, the scope agreement, the host's scope check, the cap.
    async fn insert(
        &self,
        draft: MemoryDraft,
        source_session: Option<String>,
        policy: &MemorySettings,
    ) -> Result<MemoryRecord, MemoryError> {
        let content = checked_content(&draft.content, policy)?;
        let scope_key = draft
            .scope_key
            .map(|key| key.trim().to_owned())
            .filter(|key| !key.is_empty());
        match (draft.scope, &scope_key) {
            (MemoryScope::Scoped, None) => {
                return Err(MemoryError::Invalid(
                    "a scoped entry needs the owning scope key".to_owned(),
                ));
            }
            (MemoryScope::Global, Some(key)) => {
                return Err(MemoryError::Invalid(format!(
                    "a global entry carries no scope key; use the scoped scope if it belongs to '{key}'"
                )));
            }
            _ => {}
        }
        if let Some(key) = &scope_key {
            self.check_scope(key).await?;
        }
        let cap = match draft.scope {
            MemoryScope::Global => policy.global_cap,
            MemoryScope::Scoped => policy.scoped_cap,
        };
        let entry = NewMemory {
            id: Uuid::new_v4().to_string(),
            scope: draft.scope,
            scope_key,
            kind: draft.kind,
            content,
            source_session,
        };
        match self.store.insert(&entry, u64::from(cap)).await? {
            InsertOutcome::Inserted(record) => Ok(record),
            InsertOutcome::CapExceeded { count, cap } => {
                Err(MemoryError::CapExceeded { count, cap })
            }
        }
    }
}

/// Trimmed, non-empty, within the entry limit, and unable to break out of the injected block's
/// framing (the renderer defangs the terminator too; refusing it on write keeps the stored data
/// itself clean).
fn checked_content(content: &str, policy: &MemorySettings) -> Result<String, MemoryError> {
    let content = content.trim();
    if content.is_empty() {
        return Err(MemoryError::Invalid("content must not be empty".to_owned()));
    }
    let max = policy.entry_max_chars as usize;
    if content.chars().count() > max {
        return Err(MemoryError::Invalid(format!(
            "content exceeds the {max}-character entry limit; memory wants conclusions, not transcripts"
        )));
    }
    if content
        .to_ascii_lowercase()
        .contains(MEMORY_BLOCK_TERMINATOR)
    {
        return Err(MemoryError::Invalid(format!(
            "content must not contain the '{MEMORY_BLOCK_TERMINATOR}' marker"
        )));
    }
    Ok(content.to_owned())
}

impl std::fmt::Debug for MemoryTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryTools")
            .field("scope_key", &self.scope_key)
            .finish_non_exhaustive()
    }
}

/// The built-in memory tools, bound to one turn.
#[derive(Clone)]
pub struct MemoryTools {
    /// `None`: the tools as they are, with no memory behind them.
    service: Option<MemoryService>,
    policy: MemorySettings,
    scope_key: Option<String>,
    session_id: String,
}

impl MemoryTools {
    /// The tools as they are — their names, what the model is told of them, that each changes
    /// something — with no memory behind them, for a test of what a host makes of them
    /// ([`TurnContext::with_memory_tools`]). Called, each fails: nothing is kept, and nothing was
    /// changed.
    pub fn detached() -> Self {
        Self {
            service: None,
            policy: MemorySettings::default(),
            scope_key: None,
            session_id: String::new(),
        }
    }

    /// `remember`: one durable entry, through the same validation and cap as the operator's.
    pub fn remember(&self) -> Remember {
        Remember(self.clone())
    }

    /// `forget_memory`: disables one entry the turn can see (never a hard delete).
    pub fn forget(&self) -> ForgetMemory {
        ForgetMemory(self.clone())
    }

    /// The memory a call may change, or why there is none.
    fn service(&self) -> Result<&MemoryService, ToolError> {
        match &self.service {
            None => Err("no memory is kept here; nothing was changed".into()),
            Some(_) if !self.policy.enabled => {
                Err("memory is disabled by the operator; nothing was changed".into())
            }
            Some(service) => Ok(service),
        }
    }
}

/// The `remember` tool.
pub struct Remember(MemoryTools);

impl Remember {
    pub const NAME: &'static str = "remember";
}

#[async_trait]
impl Tool for Remember {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn description(&self) -> &str {
        "Save one durable memory entry that every future conversation will see (injected as the \
         <memory> block from the next turn on). Call it when the user states a lasting \
         preference, a stable fact about their environment, or when a hard-won lesson emerges — \
         never for transient task state, and never for secrets or credentials. Store the \
         distilled conclusion in one or two sentences, not a transcript."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "content": {
                    "type": "string",
                    "description": "The distilled conclusion to store, in the user's language.",
                },
                "kind": {
                    "type": "string",
                    "enum": ["fact", "preference", "lesson"],
                    "description": "preference = how the user wants things done; fact = stable knowledge about their environment; lesson = what past work taught.",
                },
                "scope": {
                    "type": "string",
                    "enum": ["global", "scoped"],
                    "description": "global = applies to every conversation; scoped = only this conversation's active scope. Use scoped when the entry is meaningless outside it.",
                },
            },
            "required": ["content", "kind", "scope"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tools = &self.0;
        let service = tools.service()?;
        // The arguments were validated against the schema.
        let kind = input["kind"].as_str().and_then(MemoryKind::parse);
        let scope = input["scope"].as_str().and_then(MemoryScope::parse);
        let (Some(kind), Some(scope)) = (kind, scope) else {
            return Err("kind and scope must be one of the listed values".into());
        };
        let scope_key = match scope {
            MemoryScope::Global => None,
            MemoryScope::Scoped => match &tools.scope_key {
                Some(key) => Some(key.clone()),
                None => {
                    return Err(
                        "this conversation has no active scope; use the global scope \
                                for entries that apply everywhere"
                            .into(),
                    );
                }
            },
        };
        let draft = MemoryDraft {
            scope,
            scope_key,
            kind,
            content: input["content"].as_str().unwrap_or_default().to_owned(),
        };
        match service
            .insert(draft, Some(tools.session_id.clone()), &tools.policy)
            .await
        {
            Ok(saved) => Ok(json!({
                "saved": {
                    "id": saved.id,
                    "scope": saved.scope,
                    "scope_key": saved.scope_key,
                    "kind": saved.kind,
                    "content": saved.content,
                },
            })
            .into()),
            Err(MemoryError::CapExceeded { count, cap }) => Err(format!(
                "this scope already holds {count}/{cap} enabled entries; forget a stale one \
                 first or ask the operator to raise the cap"
            )
            .into()),
            Err(MemoryError::Store(error)) => Err(write_error(&error)),
            Err(error) => Err(error.to_string().into()),
        }
    }
}

/// A memory write the store did not confirm: one it could not serve may have landed.
fn write_error(error: &StoreError) -> ToolError {
    if error.is_transient() {
        ToolError::unknown(error.to_string())
    } else {
        ToolError::failed(error.to_string())
    }
}

/// The `forget_memory` tool.
pub struct ForgetMemory(MemoryTools);

impl ForgetMemory {
    pub const NAME: &'static str = "forget_memory";
}

#[async_trait]
impl Tool for ForgetMemory {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn description(&self) -> &str {
        "Retire one memory entry that is wrong or obsolete, by the id shown after it in the \
         <memory> block. Call it when the user contradicts a remembered entry or asks \
         you to forget something. The entry is disabled, not destroyed — the operator can \
         restore or purge it later."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": {
                    "type": "string",
                    "minLength": 1,
                    "description": "The entry id, exactly as shown as '(id: ...)' in the <memory> block.",
                },
            },
            "required": ["id"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        let tools = &self.0;
        let store = &tools.service()?.store;
        let id = input["id"].as_str().unwrap_or_default().trim();
        let record = match store.get(id).await {
            Ok(Some(record)) => record,
            Ok(None) => return Err(NO_SUCH_ENTRY.into()),
            Err(error) => return Err(error.to_string().into()),
        };
        // A turn retires only what it can see: global entries and its own scope's. Another
        // scope's entry answers exactly like a missing one — ids are not probeable across scopes.
        if record.scope == MemoryScope::Scoped && record.scope_key != tools.scope_key {
            return Err(NO_SUCH_ENTRY.into());
        }
        if record.disabled {
            // Forgetting twice confirms; it is not an error.
            return Ok(forgotten(&record));
        }
        match store
            .update(&record.id, record.kind, &record.content, true)
            .await
        {
            Ok(Some(saved)) => Ok(forgotten(&saved)),
            Ok(None) => Err(NO_SUCH_ENTRY.into()),
            Err(error) => Err(write_error(&error)),
        }
    }
}

/// What the model reads of an entry the turn cannot see, whether or not another scope holds it.
const NO_SUCH_ENTRY: &str = "no such memory entry";

fn forgotten(record: &MemoryRecord) -> ToolOutput {
    json!({ "forgotten": { "id": record.id, "content": record.content } }).into()
}
