//! What a deployment teaches the assistant about its domain.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use drawboy::{Frame, FrameObserver, SummaryDirectives, ToolSet, TurnPolicy, UserEntry};
use serde_json::Value;

use crate::memory::MemoryTools;
use crate::principal::Principal;
use crate::refusal::HostRefusal;

/// What the host's own middleware established about a request beside its principal — the
/// sign-in it rode, the person's language: trusted as the principal is, opaque to
/// drawboy, and handed back to the host's hooks. A request the host said nothing more of carries
/// the empty context.
#[derive(Clone, Default)]
pub struct HostContext(Option<Arc<dyn Any + Send + Sync>>);

impl HostContext {
    /// A context holding `value`, which the host's hooks read back by its type.
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self(Some(Arc::new(value)))
    }

    /// The value the host put, as the type it put it as; `None` when the context is empty or
    /// holds another type.
    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.as_deref()?.downcast_ref()
    }
}

impl fmt::Debug for HostContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "HostContext(..)"
        } else {
            "HostContext(empty)"
        })
    }
}

/// One turn, as the host sees it. The principal and the host context are trusted (the host's own
/// middleware established them); the client context and the message are not (they are whatever the
/// client sent).
#[derive(Clone, Debug)]
pub struct TurnContext {
    pub(crate) principal: Principal,
    pub(crate) host_context: HostContext,
    pub(crate) session_id: String,
    pub(crate) client_context: Option<Value>,
    pub(crate) message: Option<UserEntry>,
    pub(crate) memory_tools: Option<MemoryTools>,
}

impl TurnContext {
    /// A turn of `principal` in the session `session_id`, about which nothing more is known: what a
    /// host asks its own [`Host::prepare`] with, outside a conversation. It is a turn of an assistant
    /// that keeps no memory; one that keeps some is asked about with
    /// [`Self::with_memory_tools`], or its test passes over the memory tools in silence.
    pub fn new(principal: Principal, session_id: impl Into<String>) -> Self {
        Self {
            principal,
            host_context: HostContext::default(),
            session_id: session_id.into(),
            client_context: None,
            message: None,
            memory_tools: None,
        }
    }

    /// What the host established about the request.
    pub fn with_host_context(mut self, context: HostContext) -> Self {
        self.host_context = context;
        self
    }

    /// What the client sent with its message.
    pub fn with_client_context(mut self, context: Value) -> Self {
        self.client_context = Some(context);
        self
    }

    /// The message that began the turn.
    pub fn with_message(mut self, message: UserEntry) -> Self {
        self.message = Some(message);
        self
    }

    /// The memory tools of an assistant that keeps memory: [`MemoryTools::detached`], in a test of
    /// what a host makes of them.
    pub fn with_memory_tools(mut self, tools: MemoryTools) -> Self {
        self.memory_tools = Some(tools);
        self
    }

    /// Who the turn acts for.
    pub fn principal(&self) -> &Principal {
        &self.principal
    }

    /// What the host established about the request that started the turn.
    pub fn host_context(&self) -> &HostContext {
        &self.host_context
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// The opaque context value the client sent with its message (the page it is on, a
    /// selection): untrusted input — validate it like any request field.
    pub fn client_context(&self) -> Option<&Value> {
        self.client_context.as_ref()
    }

    /// The message that began the turn; `None` for a compaction the user asked for.
    pub fn message(&self) -> Option<&UserEntry> {
        self.message.as_ref()
    }

    /// The built-in memory tools, bound to this turn; `None` where the assistant keeps no memory —
    /// and in a turn made outside one, until it is given some ([`Self::with_memory_tools`]).
    /// Whether the model may write durable memory is the host's decision: it adds the tools to the
    /// turn's set, or does not.
    pub fn memory_tools(&self) -> Option<&MemoryTools> {
        self.memory_tools.as_ref()
    }
}

/// What a turn runs with.
pub struct TurnSetup {
    pub(crate) system_prompt: String,
    pub(crate) tools: ToolSet,
    pub(crate) context_document: Option<String>,
    pub(crate) turn_policy: TurnPolicy,
    pub(crate) summary_directives: SummaryDirectives,
}

impl TurnSetup {
    /// A turn under `system_prompt`, with no tools and the default limits. Keep the prompt
    /// byte-stable within a session — providers cache the request's prefix, and what changes from
    /// turn to turn belongs in the context document — and, where the tool set has groups, name them
    /// in it: the model loads only the groups it was taught exist.
    pub fn new(system_prompt: impl Into<String>) -> Self {
        Self {
            system_prompt: system_prompt.into(),
            tools: ToolSet::new(),
            context_document: None,
            turn_policy: TurnPolicy::default(),
            summary_directives: SummaryDirectives::default(),
        }
    }

    /// The turn's tools.
    pub fn with_tools(mut self, tools: ToolSet) -> Self {
        self.tools = tools;
        self
    }

    /// What is true right now (the page, the selection). It rides with the turn's message and is
    /// never recorded.
    pub fn with_context_document(mut self, document: impl Into<String>) -> Self {
        self.context_document = Some(document.into());
        self
    }

    /// The turn's limits.
    pub fn with_turn_policy(mut self, policy: TurnPolicy) -> Self {
        self.turn_policy = policy;
        self
    }

    /// How the summarizer writes the memo of a fold in this turn.
    pub fn with_summary_directives(mut self, directives: SummaryDirectives) -> Self {
        self.summary_directives = directives;
        self
    }

    pub fn system_prompt(&self) -> &str {
        &self.system_prompt
    }

    pub fn tools(&self) -> &ToolSet {
        &self.tools
    }

    pub fn context_document(&self) -> Option<&str> {
        self.context_document.as_deref()
    }

    pub fn turn_policy(&self) -> &TurnPolicy {
        &self.turn_policy
    }

    pub fn summary_directives(&self) -> &SummaryDirectives {
        &self.summary_directives
    }
}

/// A deployment's domain: one implementation per deployment. What a turn runs with is decided here,
/// turn by turn — so the prompt, the tools, and the limits may each differ by tenant and by person —
/// and what the process stands on is the builder's ([`crate::Assistant::builder`]).
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// What this turn runs with, or why the host refuses it.
    ///
    /// Asked once the session is held and before anything is recorded or sent, so it may wait:
    /// a quota, an entitlement, a closed conversation are read here, with `?`. Meanwhile the session
    /// stays held, and a stop — the user's, or the server's shutdown — or a client that leaves ends
    /// the wait: the future is dropped. A turn refused, stopped, or failed here leaves nothing
    /// behind, and a conversation it would have begun does not exist.
    ///
    /// Asked too of a compaction the user asks for, which sends the conversation as a turn does
    /// ([`TurnContext::message`] is `None`). A fold inside a turn is that turn's, and asks nothing
    /// again.
    async fn prepare(&self, turn: &TurnContext) -> Result<TurnSetup, HostRefusal>;

    /// Sees each frame `turn` sends, from its `turn_start` to its `finish`, as it is sent, whether
    /// or not the client still reads it: what a host tells of its turns — a metric of how they
    /// end, of the tools they call — is read here. It runs on the turn's own task, so it must not
    /// block.
    fn observe(&self, turn: &TurnContext, frame: &Frame) {
        let _ = (turn, frame);
    }
}

/// A turn's frames shown to its host's [`Host::observe`].
pub(crate) struct HostObserver {
    host: Arc<dyn Host>,
    turn: TurnContext,
}

impl HostObserver {
    pub(crate) fn new(host: Arc<dyn Host>, turn: TurnContext) -> Self {
        Self { host, turn }
    }
}

impl FrameObserver for HostObserver {
    fn observe(&self, frame: &Frame) {
        let shown = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.host.observe(&self.turn, frame);
        }));
        if shown.is_err() {
            tracing::error!(session_id = %self.turn.session_id, "the host panicked over a frame it was shown; the turn goes on");
        }
    }
}
