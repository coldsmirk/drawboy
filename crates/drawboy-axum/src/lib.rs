//! The drawboy host kit: mount a complete assistant HTTP surface (docs/PROTOCOL.md §7) into an
//! axum host.
//!
//! The host implements the storage ports ([`SessionStore`], [`ProviderStore`], [`MemoryStore`],
//! optionally [`InteractionRelay`] — `drawboy-postgres` ships them for Postgres) and the
//! [`Host`] trait (system prompt, per-turn toolset, context document, lexicon); this crate owns
//! the whole turn lifecycle — the fenced session lease with its heartbeat, the
//! record-before-execute checkpoints, context folding, the single-exit atomic commit with
//! background replay — plus session CRUD, the interactions answer endpoint, the provider
//! configuration suite, and the memory endpoints.
//!
//! Auth is deliberately absent: mount the router behind whatever middleware the host already
//! uses. Body limits are [`Limits`] with heddle-proven defaults.

mod config;
mod interactions;
mod memories;
mod memory_tools;
mod ports;
mod providers;
mod sessions;
#[cfg(feature = "in-memory")]
pub mod stores;
mod turn;

use std::sync::Arc;

use axum::Router;
use axum::routing::{get, post, put};
use drawboy::{
    ActivatedGroups, AskQuestion, AssistantConfig, Frame, InteractionBroker, InteractionContext,
    LeaseProbe, Lexicon, RequiresApproval, SummaryDirectives, Tool, ToolSet,
};
use serde_json::Value;
use tokio::sync::mpsc;

pub use ports::{
    AssistantState, CompletedTurn, DeleteOutcome, InsertOutcome, InteractionRelay, MemoryRecord,
    NewMemory, NullRelay, ProviderRecord, ProviderStore, ProviderUpdate, SessionRecord,
    SessionSearchHit, SessionStore, SessionSummary, StoreError,
};

/// The protocol version header every chat stream and session detail carries (PROTOCOL.md §1).
pub const PROTOCOL_HEADER: &str = "X-Drawboy-Protocol";
pub const PROTOCOL_VERSION: &str = "1";

/// Ceiling on one client-supplied id (PROTOCOL.md §2 id conventions): ids are opaque strings,
/// but a client-minted one is persisted and echoed, so unbounded input is refused at the
/// boundary.
pub(crate) const MAX_ID_CHARS: usize = 128;

/// Whether a client-supplied id violates the id contract (empty, over the ceiling, or carrying
/// control characters).
pub(crate) fn invalid_client_id(id: &str) -> bool {
    id.is_empty() || id.chars().count() > MAX_ID_CHARS || id.chars().any(char::is_control)
}

/// Everything the host teaches the assistant about its domain. One implementation per
/// deployment; captured once at [`AssistantBuilder::build`] (the lexicon and directives are
/// deployment constants), consulted per turn for the rest.
#[async_trait::async_trait]
pub trait Host: Send + Sync + 'static {
    /// The system prompt. MUST be byte-stable across requests (provider prompt caches key on
    /// it) and, when tool grouping is used, must name the group ids and `load_tool_group` —
    /// the model only loads groups the prompt taught it exist.
    fn system_prompt(&self) -> &str;

    /// Assemble this turn's toolset. The host decides approval gating by wrapping mutating
    /// tools via [`TurnHandle::require_approval`]; [`TurnHandle::ask_question_tool`] adds
    /// elicitation, [`TurnHandle::remember_tool`] / [`TurnHandle::forget_memory_tool`] add
    /// durable memory writes. The kit re-attaches the turn's interaction context afterwards, so
    /// the pause clock and executing-call cursor are always the turn's own.
    fn toolset(&self, turn: &TurnHandle) -> ToolSet;

    /// Render the per-turn context document from the chat request's opaque `context` value
    /// (sent alongside the prompt, never persisted — it reflects "now"). `None` for nothing.
    fn context_document(&self, context: Option<&Value>) -> Option<String>;

    /// Which memory scope this turn resolves against (heddle: the active application key).
    fn memory_scope_key(&self, context: Option<&Value>) -> Option<String> {
        let _ = context;
        None
    }

    /// Validate a scope key on memory writes (e.g. "names a real workspace"). The default
    /// accepts anything non-empty; return a display-ready message to refuse.
    async fn validate_scope_key(&self, scope_key: &str) -> Result<(), String> {
        let _ = scope_key;
        Ok(())
    }

    /// The summarizer's directives (English generic default; heddle directs zh-CN memos).
    fn summary_directives(&self) -> SummaryDirectives {
        SummaryDirectives::default()
    }

    /// The deployment's user-facing strings (English defaults; heddle passes zh-CN). The
    /// persisted markers in here must stay stable per deployment — see [`Lexicon`].
    fn lexicon(&self) -> Lexicon {
        Lexicon::default()
    }
}

/// What per-turn tool construction gets from the kit: the turn's identity and the wiring every
/// interaction-capable tool shares.
pub struct TurnHandle {
    pub session_id: String,
    /// The turn's frame stream. Host tools may clone it to emit [`Frame::Data`] extension
    /// frames while they run.
    pub frames: mpsc::Sender<Frame>,
    /// The turn's interaction wiring (broker, pause clock, executing-call cursor).
    pub interactions: InteractionContext,
    /// The fenced lease-renewal probe (see [`drawboy::LeaseProbe`]) — consulted by approval
    /// wrappers after the user approves, before the wrapped tool executes.
    pub lease: LeaseProbe,
    /// The session's activated deferred tool groups: seed for `ToolSet::with_deferred_groups`,
    /// persisted by the commit.
    pub activated_groups: ActivatedGroups,
    /// The turn's memory wiring — the policy snapshot and host-resolved scope key the built-in
    /// memory tools bind to (see [`Self::remember_tool`]).
    pub(crate) memory: memory_tools::MemoryToolWiring,
}

impl TurnHandle {
    /// Wrap a mutating tool behind the user's approval card.
    pub fn require_approval(&self, tool: Box<dyn Tool>) -> Box<dyn Tool> {
        Box::new(RequiresApproval::new(
            tool,
            self.interactions.clone(),
            self.lease.clone(),
        ))
    }

    /// The `ask_question` elicitation tool, wired to this turn.
    pub fn ask_question_tool(&self) -> Box<dyn Tool> {
        Box::new(AskQuestion::new(self.interactions.clone()))
    }

    /// The built-in `remember` tool: durable memory writes through the same validation/cap core
    /// as `POST /memories`, bound to this turn's scope and policy snapshot. Granting it is the
    /// host's explicit choice — add it to the toolset (wrapped in [`Self::require_approval`] if
    /// writes should ask first), and teach it in the system prompt.
    pub fn remember_tool(&self) -> Box<dyn Tool> {
        Box::new(memory_tools::Remember::new(self.memory.clone()))
    }

    /// The built-in `forget_memory` tool: soft-disables one entry by the id the injected
    /// `<operator_memory>` block shows (never a hard delete — that stays the operator's call
    /// through the management API). Grant it like [`Self::remember_tool`].
    pub fn forget_memory_tool(&self) -> Box<dyn Tool> {
        Box::new(memory_tools::ForgetMemory::new(self.memory.clone()))
    }
}

/// Request-body limits, host-configurable with heddle's proven numbers as defaults.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Cap on one user message — a UI text box, not a document upload.
    pub max_message_chars: usize,
    /// Caps on inline image attachments (vision-gated; clients should downscale before
    /// encoding — the byte ceiling exists for clients that don't).
    pub max_attachments: usize,
    pub max_attachment_base64_bytes: usize,
    /// Cap on one interaction answer body — it must fit a relay message (Postgres NOTIFY's
    /// payload ceiling is 8000 bytes).
    pub max_interaction_response_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_message_chars: 32_000,
            max_attachments: 8,
            max_attachment_base64_bytes: 6 * 1024 * 1024,
            max_interaction_response_bytes: 6_000,
        }
    }
}

/// The assembled assistant: the axum state behind every route. Cheap to clone (one shared
/// inner); construct through [`Assistant::builder`], mount with [`Assistant::router`].
#[derive(Clone)]
pub struct Assistant {
    inner: Arc<AssistantInner>,
}

pub(crate) struct AssistantInner {
    pub(crate) sessions: Arc<dyn SessionStore>,
    pub(crate) providers: Arc<dyn ProviderStore>,
    pub(crate) memories: Arc<dyn ports::MemoryStore>,
    pub(crate) relay: Arc<dyn InteractionRelay>,
    pub(crate) host: Arc<dyn Host>,
    pub(crate) broker: Arc<InteractionBroker>,
    pub(crate) limits: Limits,
    /// The env bootstrap: applies only while no provider state was ever saved (fresh installs).
    pub(crate) env_bootstrap: Option<AssistantConfig>,
    /// Captured once — deployment constants.
    pub(crate) lexicon: Lexicon,
    pub(crate) directives: SummaryDirectives,
}

impl Assistant {
    pub fn builder(host: impl Host) -> AssistantBuilder {
        AssistantBuilder {
            host: Arc::new(host),
            sessions: None,
            providers: None,
            memories: None,
            relay: Arc::new(NullRelay),
            limits: Limits::default(),
            env_bootstrap: None,
        }
    }

    /// The process-local interaction broker. Hand it to the relay's listening side
    /// (`drawboy-postgres`'s `RelayListener`) so answers broadcast by other replicas resolve
    /// the parks held here.
    pub fn interaction_broker(&self) -> Arc<InteractionBroker> {
        self.inner.broker.clone()
    }

    /// The memory store, exposed for host-built memory tooling beyond the built-ins
    /// ([`TurnHandle::remember_tool`] / [`TurnHandle::forget_memory_tool`]).
    pub fn memories(&self) -> Arc<dyn ports::MemoryStore> {
        self.inner.memories.clone()
    }

    /// The session store, exposed for host-built tools (e.g. episodic `search_sessions`).
    pub fn sessions(&self) -> Arc<dyn SessionStore> {
        self.inner.sessions.clone()
    }

    /// The full assistant surface as one router (PROTOCOL.md §7), ready to nest under the
    /// host's mount point (`Router::nest("/v1/assistant", assistant.router())`). Auth is the
    /// host's middleware.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/chat", post(turn::chat))
            .route("/sessions", get(sessions::list))
            .route(
                "/sessions/{id}",
                get(sessions::detail).delete(sessions::delete),
            )
            .route("/sessions/{id}/compact", post(sessions::compact))
            .route("/interactions/{id}", post(interactions::answer))
            .route("/status", get(providers::status))
            .route(
                "/config",
                get(providers::get_config).put(providers::put_config),
            )
            .route("/config/state", put(providers::put_state))
            .route(
                "/config/provider/{provider}",
                axum::routing::delete(providers::delete_provider),
            )
            .route("/config/test", post(providers::test_config))
            .route("/config/resolve", post(providers::resolve_config))
            .route("/config/models", post(providers::list_models))
            .route(
                "/memory/config",
                get(memories::get_policy).put(memories::put_policy),
            )
            .route("/memories", get(memories::list).post(memories::create))
            .route(
                "/memories/{id}",
                put(memories::update).delete(memories::delete),
            )
            .with_state(self.clone())
    }
}

/// Builds an [`Assistant`]. The three stores are mandatory; the relay defaults to
/// [`NullRelay`] (single-replica), the limits to heddle's numbers, and the env bootstrap to
/// none.
pub struct AssistantBuilder {
    host: Arc<dyn Host>,
    sessions: Option<Arc<dyn SessionStore>>,
    providers: Option<Arc<dyn ProviderStore>>,
    memories: Option<Arc<dyn ports::MemoryStore>>,
    relay: Arc<dyn InteractionRelay>,
    limits: Limits,
    env_bootstrap: Option<AssistantConfig>,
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

    pub fn memories(mut self, store: impl ports::MemoryStore + 'static) -> Self {
        self.memories = Some(Arc::new(store));
        self
    }

    pub fn relay(mut self, relay: impl InteractionRelay + 'static) -> Self {
        self.relay = Arc::new(relay);
        self
    }

    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// The env-var bootstrap configuration (see [`AssistantConfig::from_env`]): applies only
    /// until the first provider save — once anything is stored, the store is authoritative.
    pub fn env_bootstrap(mut self, config: Option<AssistantConfig>) -> Self {
        self.env_bootstrap = config;
        self
    }

    /// # Panics
    ///
    /// When a mandatory store is missing — wiring is boot-time code, and a missing store is a
    /// programming error, not a runtime condition.
    pub fn build(self) -> Assistant {
        let lexicon = self.host.lexicon();
        let directives = self.host.summary_directives();
        Assistant {
            inner: Arc::new(AssistantInner {
                sessions: self
                    .sessions
                    .expect("AssistantBuilder needs a SessionStore"),
                providers: self
                    .providers
                    .expect("AssistantBuilder needs a ProviderStore"),
                memories: self.memories.expect("AssistantBuilder needs a MemoryStore"),
                relay: self.relay,
                host: self.host,
                broker: Arc::new(InteractionBroker::new()),
                limits: self.limits,
                env_bootstrap: self.env_bootstrap,
                lexicon,
                directives,
            }),
        }
    }
}

// Re-exported so hosts implement MemoryStore without importing the module path.
pub use ports::MemoryStore;
