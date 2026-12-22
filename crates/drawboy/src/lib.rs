//! The drawboy assistant core.
//!
//! This crate owns everything between "a user message arrived" and "the turn's frames were
//! emitted and its transcript entries are ready to commit": the turn engine ([`run_turn`]) that
//! drives the tool loop round by round, the [`Tool`] abstraction hosts implement against their
//! live state, interactions (approval and question cards), drawboy's own versioned
//! [`transcript`](Entry) and its provider-aware replay, context compaction, durable memory, the
//! model-knowledge stack, and the wire protocol's [`Frame`]s and [`UiMessage`]s.
//!
//! rig-core is the provider transport ([`Transport`]) — one streaming completion per round — and
//! nothing more: no rig type crosses this crate's public API, and none is ever persisted. Every
//! provider call rides the host's own HTTP client ([`SharedHttpClient`]); the `reqwest` feature,
//! on by default, gives one to a host that brings none.
//!
//! Deliberately decoupled from any web framework and any database: the host (typically through
//! `drawboy-axum`) supplies the tools, the system prompt, the [`Lexicon`], the durable
//! [`TurnJournal`], and adapts the frame stream onto its transport.

mod catalog;
mod compaction;
mod config;
mod engine;
mod failure;
mod frame;
mod http_client;
mod interact;
mod lexicon;
mod management;
mod memory;
#[cfg(feature = "mock-provider")]
pub mod mock;
mod model;
mod models;
mod probe;
mod provider;
mod replay;
mod schema;
mod sink;
mod think;
mod tool;
mod transcript;
mod transport;
mod ui_message;
mod usage;

/// The attribute tool and journal implementations take (hosts need no dependency of their own).
pub use async_trait::async_trait;
pub use catalog::refresh_model_catalog;
pub use compaction::{
    CompactionPolicy, FOLD_FORMAT, FoldError, FoldRecord, LedgerEntry, StoredFold,
};
pub use config::{AssistantConfig, ReasoningEffort};
pub use engine::{
    Compacted, History, JournalOutcome, NoJournal, Occupancy, RequestPurpose, RequestUsage,
    RetryPolicy, TurnChannels, TurnEnd, TurnJournal, TurnOutcome, TurnPolicy, TurnRequest, compact,
    run_turn,
};
pub use failure::{FailureClass, ProviderFailure};
pub use frame::{AbortReason, CompactionMode, FinishReason, Frame, InteractionKind, UsageSource};
pub use http_client::{HttpClient, HttpError, HttpErrorKind, ResponseBody, SharedHttpClient};
pub use interact::{
    Answer, AskQuestion, InteractionAnswer, InteractionBroker, InteractionError, ParkedInteraction,
    PendingInteraction, Question, QuestionOption, Resolution, Verdict,
};
pub use lexicon::{FailureMessages, Lexicon, SummaryDirectives};
pub use management::ManagementError;
pub use memory::{
    MEMORY_BLOCK_TERMINATOR, MemoryEntry, MemoryKind, MemoryScope, MemorySettings, memory_document,
};
pub use model::{
    ModelFacts, ModelProfile, ModelSettings, ModelSource, ThinkingControl, resolve_model,
};
pub use models::{ModelListing, ModelOption, list_chat_models};
pub use probe::{list_ollama_models, probe_model};
pub use provider::{
    Missing, ModelProbe, ModelsEndpoint, ProviderKind, ProviderProfile, WindowOverride,
};
pub use sink::{CancelReason, ClientGone, FrameObserver, FrameSink, TurnCancel};
pub use tool::{
    DEFAULT_MAX_TOOL_RUNTIME, LOAD_TOOL_GROUP, Tool, ToolContext, ToolEffect, ToolGroup, ToolSet,
};
pub use transcript::{
    AssistantContent, AssistantEntry, DataPart, ENTRY_FORMAT, Entry, ImageType, InterruptReason,
    Origin, ProviderCall, ReasoningBlock, RoundEnd, StoredEntry, ToolCallBlock, ToolOutcome,
    ToolResultEntry, TranscriptError, UserContent, UserEntry, decode_entries, derive_title,
    encode_entries, mint_call_id,
};
pub use transport::Transport;
pub use ui_message::{
    AssistantPart, SUMMARY_BUDGET, ToolState, UiMessage, UserPart, clip_summary, derive_ui_messages,
};
pub use usage::{PriceTier, Pricing, Rates, TokenUsage};
