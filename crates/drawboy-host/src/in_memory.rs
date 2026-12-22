//! In-memory port implementations: honest single-process stores for demos, tests, and hosts
//! that want no persistence. Every contract of [`crate::store`] holds — only durability is
//! absent (a restart forgets everything).
//!
//! Each store is a cheap handle over shared state: clones share it, so two assistants built on
//! clones of one store (and one [`InMemoryRelay`]) behave like two replicas of one deployment.
//! Leases run on Tokio's clock, so a test can pause time and step through expiry.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drawboy::{
    ApiKey, FoldRecord, Interaction, MemoryKind, MemoryScope, MemorySettings, Occupancy,
    StoredEntry,
};
use tokio::time::Instant;
use uuid::Uuid;

use crate::principal::Principal;
use crate::runtime::RelaySink;
use crate::store::{
    Adoption, AssistantState, CancelOutcome, ClaimOutcome, ClaimRequest, CompleteOutcome,
    DeleteOutcome, FoldRow, InsertOutcome, KeyUpdate, Lease, LeaseStatus, MemoryRecord,
    MemoryStore, NewMemory, NewSession, OfferedModel, ProviderConfig, ProviderStore,
    ProviderUpdate, Published, PutOutcome, Relay, RelayedAnswer, SessionCursor, SessionMeta,
    SessionRead, SessionSearchHit, SessionStart, SessionStore, SessionSummary, StoreError,
    TurnCommit, UsageRecord, UsageRecorder,
};

/// One session's state.
struct Session {
    id: String,
    owner: Principal,
    title: Option<String>,
    occupancy: Option<Occupancy>,
    active_groups: Vec<String>,
    token: Option<Uuid>,
    locked_until: Option<Instant>,
    turn_message_id: Option<String>,
    last_message_id: Option<String>,
    last_turn_token: Option<Uuid>,
    cancel_requested: bool,
    parked: Option<Interaction>,
    entries: Vec<StoredEntry>,
    folds: Vec<FoldRow>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl Session {
    fn leased(&self, now: Instant) -> bool {
        self.token.is_some() && self.locked_until.is_some_and(|until| until > now)
    }

    fn meta(&self, now: Instant) -> SessionMeta {
        let active = self.leased(now);
        SessionMeta {
            id: self.id.clone(),
            owner: self.owner.clone(),
            title: self.title.clone(),
            length: u32::try_from(self.entries.len()).expect("transcripts stay below u32::MAX"),
            occupancy: self.occupancy,
            active_groups: self.active_groups.clone(),
            turn_active: active,
            turn_message_id: self.turn_message_id.clone().filter(|_| active),
            last_message_id: self.last_message_id.clone(),
            parked: self.parked.clone().filter(|_| active),
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    fn lease_status(&self, lease: &Lease) -> LeaseStatus {
        if self.token != Some(lease.token) {
            LeaseStatus::Lost
        } else if self.cancel_requested {
            LeaseStatus::CancelRequested
        } else {
            LeaseStatus::Held
        }
    }

    /// Replace the entries from `base` on, as a checkpoint or a commit does.
    fn write_entries(&mut self, base: u32, entries: &[StoredEntry]) -> Result<(), StoreError> {
        let base = base as usize;
        if base > self.entries.len() {
            return Err(StoreError::Permanent(format!(
                "a write at position {base} is past the transcript's end ({})",
                self.entries.len()
            )));
        }
        self.entries.truncate(base);
        self.entries.extend_from_slice(entries);
        if !entries.is_empty() && self.turn_message_id.is_some() {
            self.last_message_id = self.turn_message_id.clone();
        }
        self.updated_at = Utc::now();
        Ok(())
    }

    fn clear_lease(&mut self) {
        self.token = None;
        self.locked_until = None;
        self.turn_message_id = None;
        self.cancel_requested = false;
        self.parked = None;
    }

    fn memo(&self) -> Option<String> {
        self.folds
            .last()
            .and_then(|row| FoldRecord::decode(&row.record).ok())
            .and_then(|fold| fold.memo)
    }
}

fn expiry(lease: Duration) -> Instant {
    Instant::now() + lease
}

/// Sessions with the real fenced-lease semantics.
#[derive(Clone, Default)]
pub struct InMemorySessionStore {
    sessions: Arc<Mutex<HashMap<String, Session>>>,
}

impl InMemorySessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Session>> {
        self.sessions.lock().expect("session store poisoned")
    }
}

#[async_trait]
impl SessionStore for InMemorySessionStore {
    async fn create(&self, new: &NewSession) -> Result<Option<SessionMeta>, StoreError> {
        let mut sessions = self.lock();
        let now = Instant::now();
        if let Some(existing) = sessions.get(&new.id) {
            // The replay path: this token's own create landed.
            let replay = existing.token == Some(new.token) && existing.owner == new.owner;
            return Ok(replay.then(|| existing.meta(now)));
        }
        let stamp = Utc::now();
        let session = Session {
            id: new.id.clone(),
            owner: new.owner.clone(),
            title: new.title.clone(),
            occupancy: None,
            active_groups: Vec::new(),
            token: Some(new.token),
            locked_until: Some(expiry(new.lease)),
            turn_message_id: Some(new.message_id.clone()),
            last_message_id: None,
            last_turn_token: None,
            cancel_requested: false,
            parked: None,
            entries: Vec::new(),
            folds: Vec::new(),
            created_at: stamp,
            updated_at: stamp,
        };
        let meta = session.meta(now);
        sessions.insert(new.id.clone(), session);
        Ok(Some(meta))
    }

    async fn claim(&self, request: &ClaimRequest) -> Result<ClaimOutcome, StoreError> {
        let mut sessions = self.lock();
        let now = Instant::now();
        let Some(session) = sessions
            .get_mut(&request.session_id)
            .filter(|session| session.owner == request.owner)
        else {
            return Ok(ClaimOutcome::NotFound);
        };
        if session.leased(now) && session.token != Some(request.token) {
            return Ok(ClaimOutcome::Busy);
        }
        session.token = Some(request.token);
        session.locked_until = Some(expiry(request.lease));
        session.turn_message_id = request.message_id.clone();
        session.cancel_requested = false;
        session.parked = None;
        let fold = session.folds.last().cloned();
        let watermark = fold.as_ref().map_or(0, |row| row.upto as usize);
        Ok(ClaimOutcome::Claimed(Box::new(SessionStart {
            meta: session.meta(now),
            tail: session.entries[watermark.min(session.entries.len())..].to_vec(),
            fold,
        })))
    }

    async fn renew(&self, lease: &Lease, duration: Duration) -> Result<LeaseStatus, StoreError> {
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(&lease.session_id) else {
            return Ok(LeaseStatus::Lost);
        };
        let status = session.lease_status(lease);
        if status != LeaseStatus::Lost {
            session.locked_until = Some(expiry(duration));
        }
        Ok(status)
    }

    async fn checkpoint(
        &self,
        lease: &Lease,
        base: u32,
        entries: &[StoredEntry],
    ) -> Result<LeaseStatus, StoreError> {
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(&lease.session_id) else {
            return Ok(LeaseStatus::Lost);
        };
        let status = session.lease_status(lease);
        if status != LeaseStatus::Lost {
            session.write_entries(base, entries)?;
        }
        Ok(status)
    }

    async fn park(
        &self,
        lease: &Lease,
        interaction: Option<&Interaction>,
    ) -> Result<LeaseStatus, StoreError> {
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(&lease.session_id) else {
            return Ok(LeaseStatus::Lost);
        };
        let status = session.lease_status(lease);
        if status != LeaseStatus::Lost {
            session.parked = interaction.cloned();
        }
        Ok(status)
    }

    async fn complete(
        &self,
        lease: &Lease,
        commit: &TurnCommit,
    ) -> Result<CompleteOutcome, StoreError> {
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(&lease.session_id) else {
            return Ok(CompleteOutcome::Superseded);
        };
        if session.token != Some(lease.token) {
            return Ok(if session.last_turn_token == Some(lease.token) {
                CompleteOutcome::AlreadyCommitted
            } else {
                CompleteOutcome::Superseded
            });
        }
        session.write_entries(commit.base, &commit.entries)?;
        session.folds.extend(commit.folds.iter().cloned());
        session.occupancy = commit.occupancy;
        session.active_groups = commit.active_groups.clone();
        session.last_turn_token = Some(lease.token);
        session.clear_lease();
        session.updated_at = Utc::now();
        Ok(CompleteOutcome::Committed)
    }

    async fn release(&self, lease: &Lease) -> Result<LeaseStatus, StoreError> {
        let mut sessions = self.lock();
        let Some(session) = sessions.get_mut(&lease.session_id) else {
            return Ok(LeaseStatus::Lost);
        };
        let status = session.lease_status(lease);
        if status != LeaseStatus::Lost {
            if session.entries.is_empty() {
                sessions.remove(&lease.session_id);
            } else {
                session.clear_lease();
            }
        }
        Ok(status)
    }

    async fn request_cancel(
        &self,
        owner: &Principal,
        session_id: &str,
        message_id: &str,
    ) -> Result<CancelOutcome, StoreError> {
        let mut sessions = self.lock();
        let Some(session) = sessions
            .get_mut(session_id)
            .filter(|session| session.owner == *owner)
        else {
            return Ok(CancelOutcome::NotFound);
        };
        if !session.leased(Instant::now()) || session.turn_message_id.as_deref() != Some(message_id)
        {
            return Ok(CancelOutcome::Idle);
        }
        session.cancel_requested = true;
        Ok(CancelOutcome::Requested)
    }

    async fn meta(
        &self,
        owner: &Principal,
        session_id: &str,
    ) -> Result<Option<SessionMeta>, StoreError> {
        Ok(self
            .lock()
            .get(session_id)
            .filter(|session| session.owner == *owner)
            .map(|session| session.meta(Instant::now())))
    }

    async fn read(
        &self,
        owner: &Principal,
        session_id: &str,
        since: u32,
    ) -> Result<Option<SessionRead>, StoreError> {
        Ok(self
            .lock()
            .get(session_id)
            .filter(|session| session.owner == *owner)
            .map(|session| SessionRead {
                meta: session.meta(Instant::now()),
                entries: session.entries[(since as usize).min(session.entries.len())..].to_vec(),
                folds: session
                    .folds
                    .iter()
                    .filter(|row| row.at >= since)
                    .cloned()
                    .collect(),
            }))
    }

    async fn list(
        &self,
        owner: &Principal,
        cursor: Option<&SessionCursor>,
        limit: u32,
    ) -> Result<Vec<SessionSummary>, StoreError> {
        let now = Instant::now();
        let sessions = self.lock();
        let mut listed: Vec<&Session> = sessions
            .values()
            .filter(|session| session.owner == *owner)
            .filter(|session| {
                cursor.is_none_or(|cursor| {
                    (session.updated_at, &session.id) < (cursor.updated_at, &cursor.id)
                })
            })
            .collect();
        listed.sort_by(|a, b| (b.updated_at, &b.id).cmp(&(a.updated_at, &a.id)));
        Ok(listed
            .into_iter()
            .take(limit as usize)
            .map(|session| SessionSummary {
                id: session.id.clone(),
                title: session.title.clone(),
                turn_active: session.leased(now),
                created_at: session.created_at,
                updated_at: session.updated_at,
            })
            .collect())
    }

    async fn search(
        &self,
        owner: &Principal,
        query: &str,
        limit: u32,
    ) -> Result<Vec<SessionSearchHit>, StoreError> {
        let needle = query.to_lowercase();
        let sessions = self.lock();
        let mut hits: Vec<SessionSearchHit> = sessions
            .values()
            .filter(|session| session.owner == *owner)
            .filter_map(|session| {
                let memo = session.memo();
                let found = [session.title.as_deref(), memo.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|text| text.to_lowercase().contains(&needle));
                found.then(|| SessionSearchHit {
                    id: session.id.clone(),
                    title: session.title.clone(),
                    memo,
                    updated_at: session.updated_at,
                })
            })
            .collect();
        hits.sort_by(|a, b| (b.updated_at, &b.id).cmp(&(a.updated_at, &a.id)));
        hits.truncate(limit as usize);
        Ok(hits)
    }

    async fn delete(
        &self,
        owner: &Principal,
        session_id: &str,
    ) -> Result<DeleteOutcome, StoreError> {
        let mut sessions = self.lock();
        match sessions.get(session_id) {
            Some(session) if session.owner == *owner => {
                if session.leased(Instant::now()) {
                    Ok(DeleteOutcome::Busy)
                } else {
                    sessions.remove(session_id);
                    Ok(DeleteOutcome::Deleted)
                }
            }
            _ => Ok(DeleteOutcome::NotFound),
        }
    }
}

/// Provider configurations and the selection state.
#[derive(Clone, Default)]
pub struct InMemoryProviderStore {
    state: Arc<Mutex<ProviderState>>,
}

#[derive(Default)]
struct ProviderState {
    assistant: Option<AssistantState>,
    providers: HashMap<String, ProviderConfig>,
    offered: Vec<OfferedModel>,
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
            .state
            .lock()
            .expect("provider store poisoned")
            .assistant
            .clone())
    }

    async fn set_state(&self, state: &AssistantState) -> Result<(), StoreError> {
        self.state
            .lock()
            .expect("provider store poisoned")
            .assistant = Some(state.clone());
        Ok(())
    }

    async fn list(&self) -> Result<Vec<ProviderConfig>, StoreError> {
        let mut records: Vec<ProviderConfig> = self
            .state
            .lock()
            .expect("provider store poisoned")
            .providers
            .values()
            .cloned()
            .collect();
        records.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(records)
    }

    async fn get(&self, id: &str) -> Result<Option<ProviderConfig>, StoreError> {
        Ok(self
            .state
            .lock()
            .expect("provider store poisoned")
            .providers
            .get(id)
            .cloned())
    }

    async fn put(&self, id: &str, update: &ProviderUpdate) -> Result<PutOutcome, StoreError> {
        let mut state = self.state.lock().expect("provider store poisoned");
        let stored = state.providers.get(id);
        if stored.is_some_and(|stored| stored.kind != update.kind) {
            return Ok(PutOutcome::Moved);
        }
        let api_key = match &update.api_key {
            KeyUpdate::Keep { base_url } => match stored {
                Some(stored) if stored.base_url == *base_url => stored.api_key.clone(),
                _ => return Ok(PutOutcome::Moved),
            },
            KeyUpdate::Clear => ApiKey::default(),
            KeyUpdate::Set(key) => key.clone(),
        };
        let saved = provider_from(id, update, api_key);
        state.providers.insert(id.to_owned(), saved.clone());
        for offered in &mut state.offered {
            if offered.provider != id {
                continue;
            }
            if let Some(measured) = update
                .offered
                .iter()
                .find(|measured| measured.model == offered.model)
            {
                offered.facts = measured.facts.clone();
                offered.measured_at = update.base_url.clone();
            }
        }
        Ok(PutOutcome::Saved(Box::new(saved)))
    }

    async fn adopt(
        &self,
        id: &str,
        update: &ProviderUpdate,
        adopted: &AssistantState,
    ) -> Result<Adoption, StoreError> {
        let mut state = self.state.lock().expect("provider store poisoned");
        if let Some(existing) = &state.assistant {
            return Ok(Adoption::Declined(existing.clone()));
        }
        if !state.providers.contains_key(id) {
            let api_key = match &update.api_key {
                KeyUpdate::Set(key) => key.clone(),
                KeyUpdate::Keep { .. } | KeyUpdate::Clear => ApiKey::default(),
            };
            state
                .providers
                .insert(id.to_owned(), provider_from(id, update, api_key));
        }
        state.assistant = Some(adopted.clone());
        Ok(Adoption::Adopted)
    }

    async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        let mut state = self.state.lock().expect("provider store poisoned");
        let removed = state.providers.remove(id).is_some();
        if let Some(assistant) = state.assistant.as_mut()
            && assistant.active_provider.as_deref() == Some(id)
        {
            assistant.active_provider = None;
        }
        state.offered.retain(|offered| offered.provider != id);
        Ok(removed)
    }

    async fn offered(&self) -> Result<Vec<OfferedModel>, StoreError> {
        Ok(self
            .state
            .lock()
            .expect("provider store poisoned")
            .offered
            .clone())
    }

    async fn set_offered(&self, models: &[OfferedModel]) -> Result<(), StoreError> {
        let mut state = self.state.lock().expect("provider store poisoned");
        for (index, offered) in models.iter().enumerate() {
            if !state.providers.contains_key(&offered.provider) {
                return Err(StoreError::Permanent(format!(
                    "provider '{}' has no stored configuration",
                    offered.provider
                )));
            }
            if models[..index].iter().any(|earlier| {
                earlier.provider == offered.provider && earlier.model == offered.model
            }) {
                return Err(StoreError::Permanent(format!(
                    "'{}/{}' is offered twice",
                    offered.provider, offered.model
                )));
            }
        }
        state.offered = models.to_vec();
        Ok(())
    }
}

/// The provider `id` as `update` leaves it.
fn provider_from(id: &str, update: &ProviderUpdate, api_key: ApiKey) -> ProviderConfig {
    ProviderConfig {
        id: id.to_owned(),
        kind: update.kind.clone(),
        label: update.label.clone(),
        api_key,
        model: update.model.clone(),
        base_url: update.base_url.clone(),
        settings: update.settings.clone(),
        updated_at: Utc::now(),
    }
}

/// Memory entries and the policy.
#[derive(Clone, Default)]
pub struct InMemoryMemoryStore {
    state: Arc<Mutex<MemoryState>>,
}

#[derive(Default)]
struct MemoryState {
    policy: Option<MemorySettings>,
    entries: Vec<MemoryRecord>,
}

impl InMemoryMemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl MemoryStore for InMemoryMemoryStore {
    async fn policy(&self) -> Result<Option<MemorySettings>, StoreError> {
        Ok(self.state.lock().expect("memory store poisoned").policy)
    }

    async fn put_policy(&self, policy: &MemorySettings) -> Result<(), StoreError> {
        self.state.lock().expect("memory store poisoned").policy = Some(*policy);
        Ok(())
    }

    async fn for_turn(&self, scope_key: Option<&str>) -> Result<Vec<MemoryRecord>, StoreError> {
        let state = self.state.lock().expect("memory store poisoned");
        let mut records: Vec<MemoryRecord> = state
            .entries
            .iter()
            .filter(|record| !record.disabled)
            .filter(|record| match record.scope {
                MemoryScope::Global => true,
                MemoryScope::Scoped => {
                    scope_key.is_some() && record.scope_key.as_deref() == scope_key
                }
            })
            .cloned()
            .collect();
        newest_first(&mut records);
        Ok(records)
    }

    async fn list(
        &self,
        scope: Option<MemoryScope>,
        scope_key: Option<&str>,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        let state = self.state.lock().expect("memory store poisoned");
        let mut records: Vec<MemoryRecord> = state
            .entries
            .iter()
            .filter(|record| scope.is_none_or(|scope| record.scope == scope))
            .filter(|record| scope_key.is_none_or(|key| record.scope_key.as_deref() == Some(key)))
            .cloned()
            .collect();
        newest_first(&mut records);
        Ok(records)
    }

    async fn get(&self, id: &str) -> Result<Option<MemoryRecord>, StoreError> {
        Ok(self
            .state
            .lock()
            .expect("memory store poisoned")
            .entries
            .iter()
            .find(|record| record.id == id)
            .cloned())
    }

    async fn insert(&self, entry: &NewMemory, cap: u64) -> Result<InsertOutcome, StoreError> {
        let mut state = self.state.lock().expect("memory store poisoned");
        let count = state
            .entries
            .iter()
            .filter(|record| {
                !record.disabled
                    && record.scope == entry.scope
                    && record.scope_key == entry.scope_key
            })
            .count() as u64;
        if count >= cap {
            return Ok(InsertOutcome::CapExceeded { count, cap });
        }
        let now = Utc::now();
        let record = MemoryRecord {
            id: entry.id.clone(),
            scope: entry.scope,
            scope_key: entry.scope_key.clone(),
            kind: entry.kind,
            content: entry.content.clone(),
            source_session: entry.source_session.clone(),
            disabled: false,
            created_at: now,
            updated_at: now,
        };
        state.entries.push(record.clone());
        Ok(InsertOutcome::Inserted(record))
    }

    async fn update(
        &self,
        id: &str,
        kind: MemoryKind,
        content: &str,
        disabled: bool,
    ) -> Result<Option<MemoryRecord>, StoreError> {
        let mut state = self.state.lock().expect("memory store poisoned");
        Ok(state
            .entries
            .iter_mut()
            .find(|record| record.id == id)
            .map(|record| {
                record.kind = kind;
                record.content = content.to_owned();
                record.disabled = disabled;
                record.updated_at = Utc::now();
                record.clone()
            }))
    }

    async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        let mut state = self.state.lock().expect("memory store poisoned");
        let before = state.entries.len();
        state.entries.retain(|record| record.id != id);
        Ok(state.entries.len() != before)
    }
}

fn newest_first(records: &mut [MemoryRecord]) {
    records.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
}

/// A relay between assistants in one process — clones share it, so assistants built on clones
/// behave like replicas of one deployment.
#[derive(Clone, Default)]
pub struct InMemoryRelay {
    state: Arc<Mutex<RelayState>>,
}

#[derive(Default)]
struct RelayState {
    answers: HashMap<String, RelayedAnswer>,
    sinks: Vec<RelaySink>,
}

impl InMemoryRelay {
    pub fn new() -> Self {
        Self::default()
    }

    fn sinks(&self) -> Vec<RelaySink> {
        self.state.lock().expect("relay poisoned").sinks.clone()
    }
}

#[async_trait]
impl Relay for InMemoryRelay {
    async fn publish_answer(&self, answer: &RelayedAnswer) -> Result<Published, StoreError> {
        self.state
            .lock()
            .expect("relay poisoned")
            .answers
            .insert(answer.interaction_id.clone(), answer.clone());
        for sink in self.sinks() {
            let interaction_id = answer.interaction_id.clone();
            tokio::spawn(async move { sink.answer_published(&interaction_id).await });
        }
        Ok(Published::Relayed)
    }

    async fn take_answers(
        &self,
        interaction_ids: &[String],
    ) -> Result<Vec<RelayedAnswer>, StoreError> {
        let mut state = self.state.lock().expect("relay poisoned");
        Ok(interaction_ids
            .iter()
            .filter_map(|id| state.answers.remove(id))
            .collect())
    }

    async fn publish_cancel(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<Published, StoreError> {
        for sink in self.sinks() {
            sink.cancel_published(session_id, message_id);
        }
        Ok(Published::Relayed)
    }

    fn listen(&self, sink: RelaySink) {
        self.state.lock().expect("relay poisoned").sinks.push(sink);
    }
}

/// Keeps every usage record, for tests and demos.
#[derive(Clone, Default)]
pub struct InMemoryUsage {
    records: Arc<Mutex<Vec<UsageRecord>>>,
}

impl InMemoryUsage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn records(&self) -> Vec<UsageRecord> {
        self.records.lock().expect("usage poisoned").clone()
    }
}

#[async_trait]
impl UsageRecorder for InMemoryUsage {
    async fn record(&self, records: &[UsageRecord]) -> Result<(), StoreError> {
        self.records
            .lock()
            .expect("usage poisoned")
            .extend_from_slice(records);
        Ok(())
    }
}
