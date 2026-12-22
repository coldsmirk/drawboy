//! The assistant runtime: the [`Assistant`] handle every adapter calls, and the turn lifecycle
//! behind it.

mod journal;
mod relay;
mod sessions;
mod turn;

use std::sync::{Arc, Once};
use std::time::Duration;

use drawboy::{InteractionBroker, SharedHttpClient};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::host::Host;
use crate::memory::{MemoryScopes, MemoryService};
use crate::models::{ModelSource, Models};
use crate::principal::Principal;
use crate::providers::{ModelChoice, ProviderService};
use crate::store::{
    CancelOutcome, DeleteOutcome, LocalRelay, MemoryStore, NoUsage, Relay, SessionCursor,
    SessionSearchHit, SessionStore, SessionSummary, StoreError, UsageRecorder,
};

pub use relay::RelaySink;
pub use sessions::{
    AnswerError, AnswerOutcome, CompactError, CompactRequest, Compaction, ContextGauge,
    SessionError, SessionView,
};
pub use turn::{Attachment, ChatRequest, TurnRefusal, TurnStream};

use relay::TurnRegistry;

/// Request limits. The defaults suit a chat box: a message is typed, not a document upload.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Characters in one message.
    pub max_message_chars: usize,
    /// Image attachments on one message.
    pub max_attachments: usize,
    /// Bytes of one decoded image attachment (clients should downscale before sending).
    pub max_attachment_bytes: usize,
    /// Bytes of one interaction answer (it travels through the relay).
    pub max_answer_bytes: usize,
    /// Sessions in one list page.
    pub max_page: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_message_chars: 32_000,
            max_attachments: 8,
            max_attachment_bytes: 4 * 1024 * 1024,
            max_answer_bytes: 6_000,
            max_page: 200,
        }
    }
}

impl Limits {
    /// The largest chat request these limits admit — the HTTP adapter's body limit: every
    /// attachment base64-encoded at its ceiling, the message at four bytes a character, and
    /// room for the rest of the request.
    pub fn max_chat_body_bytes(&self) -> usize {
        let attachment = self.max_attachment_bytes.div_ceil(3).saturating_mul(4);
        self.max_attachments
            .saturating_mul(attachment)
            .saturating_add(self.max_message_chars.saturating_mul(4))
            .saturating_add(64 * 1024)
    }
}

/// The turn lease: how long one lasts, and how often a running turn renews it. The lease bounds
/// how long a dead replica's sessions stay locked; the renewal interval bounds how late a turn
/// learns it was cancelled from another replica or lost its lease — or of an answer whose relay
/// signal went missing (the parked cards' answers are collected at the same pace) — and the
/// ratio between the two is how many renewals a store outage may swallow before the lease
/// lapses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseConfig {
    pub duration: Duration,
    pub renew_every: Duration,
}

impl Default for LeaseConfig {
    fn default() -> Self {
        Self {
            duration: Duration::from_secs(120),
            renew_every: Duration::from_secs(30),
        }
    }
}

/// Whether the assistant answers, and with which models.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Status {
    pub enabled: bool,
    /// The models users may choose — the default among them. Empty while the assistant is off.
    pub models: Vec<ModelChoice>,
    /// The id of the model a request naming none runs on; `None` while the assistant is off.
    pub default_model: Option<String>,
}

/// The assistant: one per deployment, cheap to clone.
#[derive(Clone)]
pub struct Assistant {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) host: Arc<dyn Host>,
    pub(crate) sessions: Arc<dyn SessionStore>,
    pub(crate) models: ModelSource,
    /// `None`: the assistant keeps no memory.
    pub(crate) memory: Option<MemoryService>,
    pub(crate) relay: Arc<dyn Relay>,
    pub(crate) usage: Arc<dyn UsageRecorder>,
    pub(crate) broker: Arc<InteractionBroker>,
    pub(crate) turns: Arc<TurnRegistry>,
    /// Every task that holds a lease: turns, compactions, commit replays — shutdown waits on it.
    pub(crate) tasks: TaskTracker,
    /// Cancelled at shutdown: every running turn is its child.
    pub(crate) shutdown: CancellationToken,
    pub(crate) limits: Limits,
    pub(crate) lease: LeaseConfig,
    pub(crate) http: SharedHttpClient,
    listening: Once,
}

impl Inner {
    /// Listen to the other replicas from the first turn on: what they send — an answer to a card, a
    /// cancel — is for a turn that runs here. Every answer recorded before is collected as the
    /// listener connects, and a cancel stands in the session, which the turn's renewal reads.
    pub(crate) fn start_listening(&self) {
        self.listening.call_once(|| {
            let sink = RelaySink::new(
                self.broker.clone(),
                self.turns.clone(),
                self.relay.clone(),
                self.shutdown.clone(),
            );
            self.relay.listen(sink.clone());
            tokio::spawn(resync_parked(
                sink,
                self.lease.renew_every,
                self.shutdown.clone(),
            ));
        });
    }
}

impl Assistant {
    /// Build an assistant for `host`: its conversations kept in `sessions`, its turns run on
    /// `models` — one [`ModelConfig`](drawboy::ModelConfig), or those an operator manages
    /// ([`Models::managed`]). Every provider call rides a client of the crate's own
    /// ([`SharedHttpClient::reqwest`]): it connects within ten seconds and sets no overall timeout,
    /// since a streaming reply may run for minutes and the turn's policy bounds silences instead.
    #[cfg(feature = "reqwest")]
    pub fn builder(
        host: impl Host,
        sessions: impl SessionStore + 'static,
        models: impl Into<Models>,
    ) -> AssistantBuilder {
        Self::builder_with_http_client(host, sessions, models, SharedHttpClient::reqwest())
    }

    /// Build an assistant whose provider calls ride `client`, the host's own (its pool, proxy, and
    /// TLS settings).
    pub fn builder_with_http_client(
        host: impl Host,
        sessions: impl SessionStore + 'static,
        models: impl Into<Models>,
        client: SharedHttpClient,
    ) -> AssistantBuilder {
        AssistantBuilder {
            host: Arc::new(host),
            sessions: Arc::new(sessions),
            models: models.into(),
            memory: None,
            relay: Arc::new(LocalRelay),
            usage: Arc::new(NoUsage),
            limits: Limits::default(),
            lease: LeaseConfig::default(),
            http: client,
        }
    }

    /// Start a turn: the first frame of the returned stream is `turn_start`, the last `finish`.
    /// Dropping the stream is the client leaving — the turn stops at its next step and still
    /// commits. The turn runs in the span this is called in, as does every task it starts, so
    /// what its tools and the host's hooks trace stands beneath the caller's.
    pub async fn start_turn(
        &self,
        principal: &Principal,
        request: ChatRequest,
    ) -> Result<TurnStream, TurnRefusal> {
        turn::start(&self.inner, principal, request).await
    }

    /// A session as the client renders it: everything, or — `since` being a `turn_start`
    /// position — one turn back.
    pub async fn session(
        &self,
        principal: &Principal,
        session_id: &str,
        since: u32,
    ) -> Result<SessionView, SessionError> {
        sessions::read(&self.inner, principal, session_id, since).await
    }

    /// Where the user message `message_id` was recorded in the session — `None` when its
    /// transcript does not hold it: how a client whose send got no answer learns whether it
    /// landed.
    pub async fn message_position(
        &self,
        principal: &Principal,
        session_id: &str,
        message_id: &str,
    ) -> Result<Option<u32>, SessionError> {
        sessions::message_position(&self.inner, principal, session_id, message_id).await
    }

    /// The principal's sessions, most recently active first, a page at a time.
    pub async fn sessions(
        &self,
        principal: &Principal,
        cursor: Option<&SessionCursor>,
        limit: u32,
    ) -> Result<Vec<SessionSummary>, StoreError> {
        self.inner
            .sessions
            .list(
                principal,
                cursor,
                limit.clamp(1, self.inner.limits.max_page),
            )
            .await
    }

    /// Search the principal's sessions by title and memo (episodic recall for host tools).
    pub async fn search_sessions(
        &self,
        principal: &Principal,
        query: &str,
        limit: u32,
    ) -> Result<Vec<SessionSearchHit>, StoreError> {
        self.inner
            .sessions
            .search(principal, query, limit.clamp(1, self.inner.limits.max_page))
            .await
    }

    /// Delete a session — refused while a turn runs.
    pub async fn delete_session(
        &self,
        principal: &Principal,
        session_id: &str,
    ) -> Result<DeleteOutcome, StoreError> {
        self.inner.sessions.delete(principal, session_id).await
    }

    /// Fold a session's context now, between turns, in the span this is called in. The
    /// conversation is sent as a turn's is, so the host is asked first ([`Host::prepare`]).
    pub async fn compact(
        &self,
        principal: &Principal,
        request: CompactRequest,
    ) -> Result<Compaction, CompactError> {
        sessions::compact(&self.inner, principal, request).await
    }

    /// Stop the session's turn `message_id` started, on whichever replica runs it — `Idle` when
    /// that turn no longer runs (a stop that arrives late never stops the next turn).
    pub async fn cancel(
        &self,
        principal: &Principal,
        session_id: &str,
        message_id: &str,
    ) -> Result<CancelOutcome, StoreError> {
        sessions::cancel(&self.inner, principal, session_id, message_id).await
    }

    /// Answer a parked interaction card of the session's running turn.
    pub async fn answer(
        &self,
        principal: &Principal,
        session_id: &str,
        interaction_id: &str,
        answer: drawboy::InteractionAnswer,
    ) -> Result<AnswerOutcome, AnswerError> {
        sessions::answer(&self.inner, principal, session_id, interaction_id, answer).await
    }

    /// Whether the assistant answers now, and with which models.
    pub async fn status(&self) -> Result<Status, StoreError> {
        let catalog = self.inner.models.catalog().await?;
        Ok(Status {
            enabled: catalog.default_id().is_some(),
            default_model: catalog.default_id().map(str::to_owned),
            models: catalog.choices(),
        })
    }

    /// The providers an operator manages; `None` where the host names its model.
    pub fn providers(&self) -> Option<&ProviderService> {
        match &self.inner.models {
            ModelSource::Managed(providers) => Some(providers),
            ModelSource::Named(_) => None,
        }
    }

    /// Durable memory; `None` where the assistant keeps none.
    pub fn memory(&self) -> Option<&MemoryService> {
        self.inner.memory.as_ref()
    }

    pub fn limits(&self) -> &Limits {
        &self.inner.limits
    }

    /// Stop taking turns, cancel the running ones (they commit as interrupted by the
    /// shutdown), and wait up to `grace` for every lease-holding task to finish. `false` when
    /// the grace ran out first.
    pub async fn shutdown(&self, grace: Duration) -> bool {
        self.inner.shutdown.cancel();
        self.inner.tasks.close();
        tokio::time::timeout(grace, self.inner.tasks.wait())
            .await
            .is_ok()
    }
}

/// Builds an [`Assistant`]: what the process stands on, beside what [`Assistant::builder`] took.
pub struct AssistantBuilder {
    host: Arc<dyn Host>,
    sessions: Arc<dyn SessionStore>,
    models: Models,
    memory: Option<MemoryService>,
    relay: Arc<dyn Relay>,
    usage: Arc<dyn UsageRecorder>,
    limits: Limits,
    lease: LeaseConfig,
    http: SharedHttpClient,
}

impl AssistantBuilder {
    /// Keep durable memory in `store`, every entry of it global: what every later conversation
    /// reads. Without memory of either kind ([`Self::scoped_memory`]) the assistant keeps none.
    pub fn memory(mut self, store: impl MemoryStore + 'static) -> Self {
        self.memory = Some(MemoryService::new(Arc::new(store), None));
        self
    }

    /// Keep durable memory in `store`, by the host's `scopes` beside the global one.
    pub fn scoped_memory(
        mut self,
        store: impl MemoryStore + 'static,
        scopes: impl MemoryScopes,
    ) -> Self {
        self.memory = Some(MemoryService::new(Arc::new(store), Some(Arc::new(scopes))));
        self
    }

    /// Cross-replica delivery (the default, [`LocalRelay`], serves one replica).
    pub fn relay(mut self, relay: impl Relay) -> Self {
        self.relay = Arc::new(relay);
        self
    }

    /// Where token usage goes (the default records nothing).
    pub fn usage(mut self, recorder: impl UsageRecorder + 'static) -> Self {
        self.usage = Arc::new(recorder);
        self
    }

    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    pub fn lease(mut self, lease: LeaseConfig) -> Self {
        self.lease = lease;
        self
    }

    /// Assemble the assistant.
    pub fn build(self) -> Assistant {
        Assistant {
            inner: Arc::new(Inner {
                host: self.host,
                sessions: self.sessions,
                models: self.models.into_source(&self.http),
                memory: self.memory,
                relay: self.relay,
                usage: self.usage,
                broker: Arc::new(InteractionBroker::new()),
                turns: Arc::new(TurnRegistry::default()),
                tasks: TaskTracker::new(),
                shutdown: CancellationToken::new(),
                limits: self.limits,
                lease: self.lease,
                http: self.http,
                listening: Once::new(),
            }),
        }
    }
}

/// Collect the answers recorded for the cards parked here every `period`, besides the signals
/// announcing them, until shutdown: a signal is a wakeup — a missed one, or a collection that
/// failed, delays an answer and never loses it.
async fn resync_parked(sink: RelaySink, period: Duration, shutdown: CancellationToken) {
    // An interval of nothing is none.
    let mut every = tokio::time::interval(period.max(Duration::from_millis(1)));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = every.tick() => sink.resync().await,
            () = shutdown.cancelled() => return,
        }
    }
}
