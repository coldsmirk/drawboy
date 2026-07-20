//! The drawboy assistant core.
//!
//! This crate owns everything between "a user message arrived" and "the turn's frames have been
//! emitted and the history updated": the provider dispatch (six vendors behind
//! [rig](https://github.com/0xplaygrounds/rig)'s per-provider clients — see [`ProviderKind`]),
//! the multi-turn tool-use agent loop ([`run_turn`]), the [`Tool`] abstraction hosts implement
//! against their live state, the outbound protocol [`Frame`]s (docs/PROTOCOL.md), the
//! inline-`<think>` reasoning splitter, and the canonical conversation-history model (rig's
//! provider-agnostic [`Message`], from which the [`UiMessage`] display view is derived).
//!
//! Deliberately decoupled from axum and any database — the loop is testable against a mock
//! provider with no server or store. The host (typically through `drawboy-axum`) supplies the
//! tools, the system prompt, the [`Lexicon`], persists the history, and adapts the frame stream
//! onto SSE.

mod agent;
mod catalog;
mod compact;
mod config;
mod frame;
mod history;
mod interact;
mod lazy;
mod lexicon;
mod memory;
#[cfg(feature = "mock-provider")]
pub mod mock;
mod model;
mod models;
mod ollama;
mod provider;
mod think;
mod tool;
mod ui_message;

pub use agent::{
    CheckpointOutcome, MAX_TOOL_TURNS, TurnCheckpoint, TurnUsage, no_checkpoint, probe_provider,
    run_turn,
};
pub use catalog::{CatalogModel, refresh_model_catalog};
pub use compact::summarize_history;
pub use config::AssistantConfig;
pub use frame::{AbortReason, CompactionMode, Frame, InteractionKind, UsageSource};
pub use history::{
    HISTORY_BYTE_BUDGET, assemble_context, build_compacted_history, compaction_cut,
    context_over_budget, derive_title, estimate_text_tokens, estimate_tokens, history_value,
    parse_history, prune_stale_tool_results, truncate_start,
};
pub use interact::{
    AskQuestion, ExecutionCursor, InteractionBroker, InteractionContext, InteractionPauses,
    LeaseProbe, RequiresApproval, always_current_lease,
};
pub use lazy::{ActivatedGroups, ToolGroup};
pub use lexicon::{Lexicon, SummaryDirectives};
pub use memory::{
    MEMORY_BLOCK_TERMINATOR, MEMORY_CAP_RANGE, MEMORY_ENTRY_CHARS_RANGE,
    MEMORY_INJECT_BUDGET_RANGE, MemoryEntry, MemoryKind, MemoryScope, MemorySettings,
    memory_document,
};
pub use model::{ResolvedModel, resolve_model};
pub use models::{ModelListing, ModelOption, list_chat_models};
pub use ollama::{ProbedModel, list_ollama_models, probe_ollama_model};
pub use provider::{ModelsEndpoint, ProviderKind, ProviderProfile, WindowOverride};
// The canonical history/content types (rig's), re-exported so hosts never depend on rig.
pub use rig::OneOrMany;
pub use rig::message::{ImageMediaType, Message, MimeType, UserContent};
pub use tool::{Tool, ToolSet};
pub use ui_message::{AssistantPart, ToolState, UiMessage, UserPart, derive_ui_messages};

/// Failure modes of one assistant turn. Messages are English (they are also log lines); the
/// host kit maps them onto the terminal wire frames — [`AssistantError::Provider`] carries a
/// display-ready message (built through the deployment's [`Lexicon`]) and becomes an `error`
/// frame, while the runtime terminations become machine-readable `abort` frames the client
/// localizes (see [`AbortReason`]).
#[derive(Debug, thiserror::Error)]
pub enum AssistantError {
    /// The provider call failed (client construction, HTTP, or an in-stream error). The message
    /// is display-ready, already rendered through the lexicon.
    #[error("{0}")]
    Provider(String),
    /// No event arrived from the provider within the per-event deadline — a wedged upstream must
    /// not hold the client's SSE connection open forever.
    #[error("the provider stream stalled ({0}s without data); the turn was aborted")]
    Stalled(u64),
    /// A pending tool call did not settle within the tool-runtime budget (a hung tool). The
    /// turn aborts with the call committed under the result-unknown placeholder — its side
    /// effect may have happened.
    #[error(
        "a tool ran past its {0}s budget; the turn was aborted with the call recorded result-unknown"
    )]
    ToolTimeout(u64),
    /// The client consuming the turn's frames went away (SSE connection dropped) — the
    /// cancellation signal. The turn stops after the partial commit; nothing is reported.
    #[error("client disconnected")]
    ClientGone,
    /// A durable checkpoint found the turn superseded (another turn claimed the session after
    /// missed lease renewals). The turn stops before its next side effect: a successor's fence
    /// would discard this turn's record, and an unrecorded mutation is worse than a stopped one.
    #[error("the turn was superseded by a newer one and aborted")]
    Superseded,
    /// A durable checkpoint could not be persisted (store outage, retries exhausted). The turn
    /// stops before its next side effect — the audit invariant: no mutation may run whose record
    /// cannot land.
    #[error(
        "the store could not record tool execution; the turn was aborted to keep the audit record complete"
    )]
    AuditUnavailable,
}

impl AssistantError {
    /// The machine-readable abort classification, when this failure is a runtime termination
    /// rather than a provider problem; `None` for [`AssistantError::Provider`] (an `error`
    /// frame) and [`AssistantError::ClientGone`] (nobody is listening).
    pub fn abort_reason(&self) -> Option<AbortReason> {
        match self {
            Self::Stalled(_) => Some(AbortReason::Stalled),
            Self::ToolTimeout(_) => Some(AbortReason::ToolTimeout),
            Self::Superseded => Some(AbortReason::Superseded),
            Self::AuditUnavailable => Some(AbortReason::AuditUnavailable),
            Self::Provider(_) | Self::ClientGone => None,
        }
    }
}
