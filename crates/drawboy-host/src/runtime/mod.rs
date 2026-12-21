//! The assistant runtime: the [`Assistant`] handle every adapter calls, and the turn lifecycle
//! behind it.

mod journal;
mod relay;
mod sessions;
mod turn;

use std::sync::Arc;
use std::time::Duration;

use drawboy::{
    AssistantConfig, InteractionBroker, SharedHttpClient, SummaryDirectives, TurnPolicy,
};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::host::{Host, HostContext};
use crate::memory::MemoryService;
use crate::principal::Principal;
use crate::providers::{ModelChoice, ProviderService};
use crate::store::{
    CancelOutcome, DeleteOutcome, LocalRelay, MemoryStore, NoUsage, ProviderStore, Relay,
    SessionCursor, SessionSearchHit, SessionStore, SessionSummary, StoreError, UsageRecorder,
};

pub use relay::RelaySink;
pub use sessions::{
    AnswerError, AnswerOutcome, CompactError, Compaction, ContextGauge, SessionError, SessionView,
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
        let attachment = self.max_attachment_bytes.div_ceil(3) * 4;
        self.max_attachments * attachment + self.max_message_chars * 4 + 64 * 1024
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
    pub(crate) providers: ProviderService,
    pub(crate) memory: MemoryService,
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
    pub(crate) directives: SummaryDirectives,
    pub(crate) policy: TurnPolicy,
}

impl Assistant {
    pub fn builder(host: impl Host) -> AssistantBuilder {
        AssistantBuilder {
            host: Arc::new(host),
            sessions: None,
            providers: None,
            memories: None,
            relay: Arc::new(LocalRelay),
            usage: Arc::new(NoUsage),
            limits: Limits::default(),
            lease: LeaseConfig::default(),
            env: None,
            http: None,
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
    /// position — one turn back; its words in the lexicon the host chooses by
    /// `host_context`.
    pub async fn session(
        &self,
        principal: &Principal,
        host_context: &HostContext,
        session_id: &str,
        since: u32,
    ) -> Result<SessionView, SessionError> {
        sessions::read(&self.inner, principal, host_context, session_id, since).await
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

    /// Fold a session's context now, between turns, for the model its next turn runs on (the
    /// one `model` names, or the default), in the span this is called in.
    pub async fn compact(
        &self,
        principal: &Principal,
        session_id: &str,
        model: Option<&str>,
    ) -> Result<Compaction, CompactError> {
        sessions::compact(&self.inner, principal, session_id, model).await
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
        let catalog = self.inner.providers.catalog().await?;
        Ok(Status {
            enabled: catalog.default_id().is_some(),
            default_model: catalog.default_id().map(str::to_owned),
            models: catalog.choices(),
        })
    }

    /// Provider configuration.
    pub fn providers(&self) -> &ProviderService {
        &self.inner.providers
    }

    /// Durable memory.
    pub fn memory(&self) -> &MemoryService {
        &self.inner.memory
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

/// Builds an [`Assistant`].
pub struct AssistantBuilder {
    host: Arc<dyn Host>,
    sessions: Option<Arc<dyn SessionStore>>,
    providers: Option<Arc<dyn ProviderStore>>,
    memories: Option<Arc<dyn MemoryStore>>,
    relay: Arc<dyn Relay>,
    usage: Arc<dyn UsageRecorder>,
    limits: Limits,
    lease: LeaseConfig,
    env: Option<AssistantConfig>,
    http: Option<SharedHttpClient>,
}

impl AssistantBuilder {
    pub fn sessions(mut self, store: impl SessionStore + 'static) -> Self {
        self.sessions = Some(Arc::new(store));
        self
    }

    pub fn providers(mut self, store: impl ProviderStore + 'static) -> Self {
        self.providers = Some(Arc::new(store));
        self
    }

    pub fn memories(mut self, store: impl MemoryStore + 'static) -> Self {
        self.memories = Some(Arc::new(store));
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

    /// The environment's configuration ([`AssistantConfig::from_env`]): adopted into the store
    /// while nothing was ever saved there.
    pub fn env_bootstrap(mut self, config: Option<AssistantConfig>) -> Self {
        self.env = config;
        self
    }

    /// The HTTP client every provider call rides (its pool, proxy, and TLS settings). Without
    /// one, the `reqwest` feature's default serves ([`SharedHttpClient::reqwest`]): it connects
    /// within ten seconds and sets no overall timeout — a streaming reply may legitimately run
    /// for minutes; the turn policy bounds silences instead.
    pub fn http_client(mut self, http: SharedHttpClient) -> Self {
        self.http = Some(http);
        self
    }

    /// Assemble the assistant and start its relay listener, and the collection of parked cards'
    /// answers on a clock — inside a Tokio runtime.
    ///
    /// # Panics
    ///
    /// When a store is missing, or the HTTP client where the `reqwest` feature gives no default:
    /// wiring is boot code, and a missing part is a programming error.
    pub fn build(self) -> Assistant {
        let http = self
            .http
            .or_else(default_http_client)
            .expect("AssistantBuilder needs an HTTP client");
        let sessions = self
            .sessions
            .expect("AssistantBuilder needs a SessionStore");
        let providers = self
            .providers
            .expect("AssistantBuilder needs a ProviderStore");
        let memories = self.memories.expect("AssistantBuilder needs a MemoryStore");
        let broker = Arc::new(InteractionBroker::new());
        let turns = Arc::new(TurnRegistry::default());
        let inner = Arc::new(Inner {
            directives: self.host.summary_directives(),
            policy: self.host.turn_policy(),
            memory: MemoryService::new(memories, self.host.clone()),
            providers: ProviderService::new(providers, self.env, http.clone()),
            host: self.host,
            sessions,
            relay: self.relay,
            usage: self.usage,
            broker: broker.clone(),
            turns: turns.clone(),
            tasks: TaskTracker::new(),
            shutdown: CancellationToken::new(),
            limits: self.limits,
            lease: self.lease,
            http,
        });
        let sink = RelaySink::new(broker, turns, inner.relay.clone(), inner.shutdown.clone());
        inner.relay.listen(sink.clone());
        tokio::spawn(resync_parked(
            sink,
            inner.lease.renew_every,
            inner.shutdown.clone(),
        ));
        Assistant { inner }
    }
}

/// Collect the answers recorded for the cards parked here every `period`, besides the signals
/// announcing them, until shutdown: a signal is a wakeup — a missed one, or a collection that
/// failed, delays an answer and never loses it.
async fn resync_parked(sink: RelaySink, period: Duration, shutdown: CancellationToken) {
    let mut every = tokio::time::interval(period);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = every.tick() => sink.resync().await,
            () = shutdown.cancelled() => return,
        }
    }
}

/// The HTTP client a host that names none takes: reqwest's, where the feature gives one.
fn default_http_client() -> Option<SharedHttpClient> {
    #[cfg(feature = "reqwest")]
    return Some(SharedHttpClient::reqwest());
    #[cfg(not(feature = "reqwest"))]
    return None;
}
