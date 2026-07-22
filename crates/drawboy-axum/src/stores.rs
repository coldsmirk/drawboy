//! In-memory port implementations (feature `in-memory`): honest single-process stores for
//! demos, tests, and hosts that genuinely want no persistence. Every fenced-lease invariant of
//! the port contracts is implemented for real — only durability is absent (a restart forgets
//! everything).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drawboy::MemorySettings;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::ports::{
    AssistantState, CompletedTurn, DeleteOutcome, InsertOutcome, MemoryRecord, MemoryStore,
    NewMemory, ProviderRecord, ProviderStore, ProviderUpdate, SessionRecord, SessionSearchHit,
    SessionStore, SessionSummary, StoreError,
};

fn expiry(lease: Duration) -> DateTime<Utc> {
    Utc::now() + chrono::Duration::from_std(lease).unwrap_or(chrono::Duration::seconds(900))
}

/// Sessions with real fenced-lease semantics, in one mutex-guarded map.
#[derive(Default)]
pub struct InMemorySessionStore {
    rows: Mutex<HashMap<String, SessionRecord>>,
}

impl InMemorySessionStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl SessionStore for InMemorySessionStore {
    async fn create(
        &self,
        id: &str,
        token: Uuid,
        title: &str,
        lease: Duration,
        message_id: &str,
    ) -> Result<SessionRecord, StoreError> {
        let mut rows = self.rows.lock().expect("session store poisoned");
        if let Some(existing) = rows.get(id) {
            // The replay path: our own landed create, verified by token; anything else is a
            // genuine collision and must surface.
            return if existing.turn_token == Some(token) {
                Ok(existing.clone())
            } else {
                Err(StoreError(format!("session id collision on create: {id}")))
            };
        }
        let now = Utc::now();
        let record = SessionRecord {
            id: id.to_owned(),
            title: title.to_owned(),
            history: json!([]),
            turn_token: Some(token),
            locked_until: Some(expiry(lease)),
            turn_message_id: Some(message_id.to_owned()),
            last_message_id: None,
            context_tokens: None,
            summary: None,
            summary_upto: 0,
            active_tool_groups: json!([]),
            created_at: now,
            updated_at: now,
        };
        rows.insert(id.to_owned(), record.clone());
        Ok(record)
    }

    async fn claim(
        &self,
        id: &str,
        token: Uuid,
        lease: Duration,
        message_id: Option<&str>,
    ) -> Result<Option<SessionRecord>, StoreError> {
        let mut rows = self.rows.lock().expect("session store poisoned");
        let Some(row) = rows.get_mut(id) else {
            return Ok(None);
        };
        let free = row.locked_until.is_none_or(|until| until < Utc::now())
            || row.turn_token == Some(token);
        if !free {
            return Ok(None);
        }
        row.turn_token = Some(token);
        row.locked_until = Some(expiry(lease));
        row.turn_message_id = message_id.map(str::to_owned);
        Ok(Some(row.clone()))
    }

    async fn renew(&self, id: &str, token: Uuid, lease: Duration) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock().expect("session store poisoned");
        let Some(row) = rows.get_mut(id) else {
            return Ok(false);
        };
        if row.turn_token != Some(token) {
            return Ok(false);
        }
        row.locked_until = Some(expiry(lease));
        Ok(true)
    }

    async fn checkpoint(&self, id: &str, history: Value, token: Uuid) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock().expect("session store poisoned");
        let Some(row) = rows.get_mut(id) else {
            return Ok(false);
        };
        if row.turn_token != Some(token) {
            return Ok(false);
        }
        row.history = history;
        row.last_message_id = row.turn_message_id.clone().or(row.last_message_id.take());
        row.updated_at = Utc::now();
        Ok(true)
    }

    async fn complete(&self, id: &str, turn: CompletedTurn) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock().expect("session store poisoned");
        let Some(row) = rows.get_mut(id) else {
            return Ok(false);
        };
        if row.turn_token != Some(turn.token) {
            return Ok(false);
        }
        row.history = turn.history;
        row.context_tokens = turn.context_tokens;
        row.summary = turn.summary;
        row.summary_upto = turn.summary_upto;
        row.active_tool_groups = turn.active_tool_groups;
        row.last_message_id = row.turn_message_id.take().or(row.last_message_id.take());
        row.turn_message_id = None;
        row.turn_token = None;
        row.locked_until = None;
        row.updated_at = Utc::now();
        Ok(true)
    }

    async fn get(&self, id: &str) -> Result<Option<SessionRecord>, StoreError> {
        Ok(self
            .rows
            .lock()
            .expect("session store poisoned")
            .get(id)
            .cloned())
    }

    async fn list(&self) -> Result<Vec<SessionSummary>, StoreError> {
        let rows = self.rows.lock().expect("session store poisoned");
        let mut summaries: Vec<SessionSummary> = rows
            .values()
            .map(|row| SessionSummary {
                id: row.id.clone(),
                title: row.title.clone(),
                created_at: row.created_at,
                updated_at: row.updated_at,
            })
            .collect();
        summaries.sort_by_key(|summary| std::cmp::Reverse(summary.updated_at));
        Ok(summaries)
    }

    async fn search(&self, query: &str, limit: u64) -> Result<Vec<SessionSearchHit>, StoreError> {
        let needle = query.to_lowercase();
        let rows = self.rows.lock().expect("session store poisoned");
        let mut hits: Vec<SessionSearchHit> = rows
            .values()
            .filter(|row| {
                row.title.to_lowercase().contains(&needle)
                    || row
                        .summary
                        .as_deref()
                        .is_some_and(|summary| summary.to_lowercase().contains(&needle))
            })
            .map(|row| SessionSearchHit {
                id: row.id.clone(),
                title: row.title.clone(),
                summary: row.summary.clone(),
                updated_at: row.updated_at,
            })
            .collect();
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.updated_at));
        hits.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(hits)
    }

    async fn delete(&self, id: &str) -> Result<DeleteOutcome, StoreError> {
        let mut rows = self.rows.lock().expect("session store poisoned");
        match rows.get(id) {
            None => Ok(DeleteOutcome::NotFound),
            Some(row) if row.locked_until.is_some_and(|until| until > Utc::now()) => {
                Ok(DeleteOutcome::Locked)
            }
            Some(_) => {
                rows.remove(id);
                Ok(DeleteOutcome::Deleted)
            }
        }
    }
}

#[derive(Default)]
struct ProviderState {
    state: Option<AssistantState>,
    rows: HashMap<String, ProviderRecord>,
}

/// Provider rows + selection state in memory. Mirrors the Postgres adapter's convention: the
/// first save creates the state row (enabled, first provider active).
#[derive(Default)]
pub struct InMemoryProviderStore {
    inner: Mutex<ProviderState>,
}

impl InMemoryProviderStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl ProviderStore for InMemoryProviderStore {
    async fn state(&self) -> Result<Option<AssistantState>, StoreError> {
        Ok(self
            .inner
            .lock()
            .expect("provider store poisoned")
            .state
            .clone())
    }

    async fn set_enabled(&self, enabled: bool) -> Result<(), StoreError> {
        let mut inner = self.inner.lock().expect("provider store poisoned");
        let state = inner.state.get_or_insert(AssistantState {
            enabled: false,
            active_provider: None,
        });
        state.enabled = enabled;
        Ok(())
    }

    async fn set_active(&self, provider: Option<&str>) -> Result<(), StoreError> {
        let mut inner = self.inner.lock().expect("provider store poisoned");
        let state = inner.state.get_or_insert(AssistantState {
            enabled: true,
            active_provider: None,
        });
        state.active_provider = provider.map(str::to_owned);
        Ok(())
    }

    async fn list(&self) -> Result<Vec<ProviderRecord>, StoreError> {
        let inner = self.inner.lock().expect("provider store poisoned");
        let mut rows: Vec<ProviderRecord> = inner.rows.values().cloned().collect();
        rows.sort_by(|a, b| a.provider.cmp(&b.provider));
        Ok(rows)
    }

    async fn get(&self, provider: &str) -> Result<Option<ProviderRecord>, StoreError> {
        Ok(self
            .inner
            .lock()
            .expect("provider store poisoned")
            .rows
            .get(provider)
            .cloned())
    }

    async fn put(
        &self,
        provider: &str,
        update: ProviderUpdate,
    ) -> Result<ProviderRecord, StoreError> {
        let mut inner = self.inner.lock().expect("provider store poisoned");
        let record = inner
            .rows
            .entry(provider.to_owned())
            .or_insert_with(|| ProviderRecord {
                provider: provider.to_owned(),
                api_key: String::new(),
                model: String::new(),
                base_url: String::new(),
                context_window: None,
                vision: false,
            });
        if let Some(key) = update.api_key {
            record.api_key = key;
        }
        record.model = update.model;
        record.base_url = update.base_url;
        record.context_window = update.context_window;
        record.vision = update.vision;
        let saved = record.clone();
        // The first save adopts the store as authoritative and activates the provider — the
        // same convention as the Postgres adapter.
        if inner.state.is_none() {
            inner.state = Some(AssistantState {
                enabled: true,
                active_provider: Some(provider.to_owned()),
            });
        }
        Ok(saved)
    }

    async fn delete(&self, provider: &str) -> Result<bool, StoreError> {
        let mut inner = self.inner.lock().expect("provider store poisoned");
        let removed = inner.rows.remove(provider).is_some();
        if removed
            && let Some(state) = &mut inner.state
            && state.active_provider.as_deref() == Some(provider)
        {
            state.active_provider = None;
        }
        Ok(removed)
    }
}

#[derive(Default)]
struct MemoryState {
    policy: Option<MemorySettings>,
    rows: HashMap<String, MemoryRecord>,
}

/// Memory entries + policy in memory, with the capped insert serialized by the store mutex.
#[derive(Default)]
pub struct InMemoryMemoryStore {
    inner: Mutex<MemoryState>,
}

impl InMemoryMemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl MemoryStore for InMemoryMemoryStore {
    async fn policy(&self) -> Result<Option<MemorySettings>, StoreError> {
        Ok(self.inner.lock().expect("memory store poisoned").policy)
    }

    async fn put_policy(&self, policy: &MemorySettings) -> Result<(), StoreError> {
        self.inner.lock().expect("memory store poisoned").policy = Some(*policy);
        Ok(())
    }

    async fn for_turn(&self, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError> {
        let inner = self.inner.lock().expect("memory store poisoned");
        let mut rows: Vec<MemoryRecord> = inner
            .rows
            .values()
            .filter(|row| !row.disabled)
            .filter(|row| {
                row.scope == "platform"
                    || (row.scope == "scoped" && row.scope_key.as_deref() == scope_key)
            })
            .cloned()
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        Ok(rows)
    }

    async fn list(
        &self,
        scope: Option<&str>,
        scope_key: Option<&str>,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        let inner = self.inner.lock().expect("memory store poisoned");
        let mut rows: Vec<MemoryRecord> = inner
            .rows
            .values()
            .filter(|row| scope.is_none_or(|scope| row.scope == scope))
            .filter(|row| scope_key.is_none_or(|key| row.scope_key.as_deref() == Some(key)))
            .cloned()
            .collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        Ok(rows)
    }

    async fn get(&self, id: &str) -> Result<Option<MemoryRecord>, StoreError> {
        Ok(self
            .inner
            .lock()
            .expect("memory store poisoned")
            .rows
            .get(id)
            .cloned())
    }

    async fn insert(&self, entry: NewMemory, cap: u64) -> Result<InsertOutcome, StoreError> {
        let mut inner = self.inner.lock().expect("memory store poisoned");
        let count = inner
            .rows
            .values()
            .filter(|row| !row.disabled && row.scope == entry.scope)
            .filter(|row| entry.scope_key.is_none() || row.scope_key == entry.scope_key)
            .count() as u64;
        if count >= cap {
            return Ok(InsertOutcome::CapExceeded { count, cap });
        }
        let now = Utc::now();
        let record = MemoryRecord {
            id: entry.id,
            scope: entry.scope,
            scope_key: entry.scope_key,
            kind: entry.kind,
            content: entry.content,
            source_session: entry.source_session,
            disabled: false,
            created_at: now,
            updated_at: now,
        };
        inner.rows.insert(record.id.clone(), record.clone());
        Ok(InsertOutcome::Inserted(record))
    }

    async fn update(
        &self,
        id: &str,
        kind: &str,
        content: &str,
        disabled: bool,
    ) -> Result<Option<MemoryRecord>, StoreError> {
        let mut inner = self.inner.lock().expect("memory store poisoned");
        let Some(row) = inner.rows.get_mut(id) else {
            return Ok(None);
        };
        row.kind = kind.to_owned();
        row.content = content.to_owned();
        row.disabled = disabled;
        row.updated_at = Utc::now();
        Ok(Some(row.clone()))
    }

    async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        Ok(self
            .inner
            .lock()
            .expect("memory store poisoned")
            .rows
            .remove(id)
            .is_some())
    }
}
