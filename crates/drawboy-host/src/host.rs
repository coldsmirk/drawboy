//! What a deployment teaches the assistant about its domain.

use async_trait::async_trait;
use drawboy::{Lexicon, SummaryDirectives, ToolSet, TurnPolicy};
use serde_json::Value;

use crate::memory::MemoryTools;
use crate::principal::Principal;

/// One turn's inputs, as the host's hooks see them. The principal is trusted (the host's own
/// middleware established it); the client context is not (it is whatever the client sent).
#[derive(Clone, Debug)]
pub struct TurnContext {
    pub(crate) principal: Principal,
    pub(crate) session_id: String,
    pub(crate) client_context: Option<Value>,
}

impl TurnContext {
    /// Who the turn acts for.
    pub fn principal(&self) -> &Principal {
        &self.principal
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

/// A deployment's domain. One implementation per deployment; the lexicon, the directives, and
/// the turn policy are read once when the assistant is built, the rest per turn.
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

    /// The deployment's user-facing strings.
    fn lexicon(&self) -> Lexicon {
        Lexicon::default()
    }

    /// A turn's limits.
    fn turn_policy(&self) -> TurnPolicy {
        TurnPolicy::default()
    }
}
