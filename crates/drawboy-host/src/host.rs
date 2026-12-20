//! What a deployment teaches the assistant about its domain.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use drawboy::{Frame, FrameObserver, Lexicon, SummaryDirectives, ToolSet, TurnPolicy};
use serde_json::Value;

use crate::memory::MemoryTools;
use crate::principal::Principal;

/// What the host's own middleware established about a request beside its principal — the
/// sign-in it rode, the language it is answered in: trusted as the principal is, opaque to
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

/// One turn's inputs, as the host's hooks see them. The principal and the host context are
/// trusted (the host's own middleware established them); the client context is not (it is
/// whatever the client sent).
#[derive(Clone, Debug)]
pub struct TurnContext {
    pub(crate) principal: Principal,
    pub(crate) host_context: HostContext,
    pub(crate) session_id: String,
    pub(crate) client_context: Option<Value>,
}

impl TurnContext {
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
}

/// A deployment's domain. One implementation per deployment; the directives and the turn policy
/// are read once when the assistant is built, the lexicon per request, the rest per turn.
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// The system prompt. Byte-stable across requests — providers cache the request prefix —
    /// and, when the tool set has groups, it names them: the model loads only the groups it was
    /// taught exist.
    fn system_prompt(&self) -> &str;

    /// This turn's tools. `memory` offers the built-in memory tools bound to this turn; whether
    /// the model may write durable memory is the host's decision (grant them explicitly,
    /// behind approval if writes should ask first).
    fn tools(&self, turn: &TurnContext, memory: &MemoryTools) -> ToolSet;

    /// The per-turn context document: what is true right now (the page, the selection). It
    /// rides with the turn's message and is never persisted.
    fn context_document(&self, turn: &TurnContext) -> Option<String> {
        let _ = turn;
        None
    }

    /// The memory scope this turn reads and writes (a workspace, an application), besides the
    /// platform-wide entries.
    fn memory_scope_key(&self, turn: &TurnContext) -> Option<String> {
        let _ = turn;
        None
    }

    /// Accept or refuse a scope key on a memory write (for example: "names a real
    /// workspace"). The message is display-ready.
    async fn validate_scope_key(&self, scope_key: &str) -> Result<(), String> {
        let _ = scope_key;
        Ok(())
    }

    /// How the summarizer writes memos.
    fn summary_directives(&self) -> SummaryDirectives {
        SummaryDirectives::default()
    }

    /// The user-facing strings a request is answered in — a failed turn's message, a commit's
    /// notice, a blank session's title — chosen per request from what the host established of
    /// it, so a host answers each person in their own language.
    fn lexicon(&self, context: &HostContext) -> Lexicon {
        let _ = context;
        Lexicon::default()
    }

    /// A turn's limits.
    fn turn_policy(&self) -> TurnPolicy {
        TurnPolicy::default()
    }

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
        self.host.observe(&self.turn, frame);
    }
}
