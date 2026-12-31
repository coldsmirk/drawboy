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
//! `drawboy-axum`) supplies the tools, the system prompt, the durable
//! [`TurnJournal`], and adapts the frame stream onto its transport.

mod api_key;
mod catalog;
mod clip;
mod compaction;
mod config;
mod engine;
mod failure;
mod frame;
mod http_client;
mod id;
mod interact;
mod json;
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
mod tool_set;
mod transcript;
mod transport;
mod ui_message;
mod usage;

pub use api_key::ApiKey;
/// The attribute tool and journal implementations take (hosts need no dependency of their own).
pub use async_trait::async_trait;
pub use catalog::refresh_model_catalog;
pub use clip::MAX_DISPLAY_BYTES;
pub use compaction::{
    CompactionPolicy, FOLD_FORMAT, FoldError, FoldRecord, LedgerEntry, StoredFold,
    SummaryDirectives,
};
pub use config::{ModelConfig, ReasoningEffort};
pub use engine::{
    Compacted, History, JournalOutcome, NoJournal, Occupancy, RequestPurpose, RequestUsage,
    RetryPolicy, TurnChannels, TurnEnd, TurnJournal, TurnOutcome, TurnPolicy, TurnRequest, compact,
    run_turn,
};
pub use failure::{FailureClass, ProviderFailure};
pub use frame::{
    AbortReason, CommitFailure, CompactionMode, FinishReason, Frame, TurnErrorCode, UsageSource,
};
pub use http_client::{HttpClient, HttpError, HttpErrorKind, ResponseBody, SharedHttpClient};
pub use id::{InvalidId, check_id, check_provider_id};
pub use interact::{
    Answer, AskQuestion, Interaction, InteractionAnswer, InteractionBroker, InteractionError,
    InvalidAnswer, PendingInteraction, Question, QuestionAnswer, QuestionOption, Resolution,
    Verdict,
};
pub use management::ManagementError;
pub use memory::{
    InvalidMemorySettings, MEMORY_BLOCK_TERMINATOR, MemoryEntry, MemoryKind, MemoryScope,
    MemorySettings, memory_document,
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
pub use tool::{Tool, ToolContext, ToolEffect, ToolError, ToolOutput};
pub use tool_set::{
    Approval, DEFAULT_MAX_TOOL_RUNTIME, LOAD_TOOL_GROUP, ToolCall, ToolGroup, ToolSet, ToolSetError,
};
pub use transcript::{
    AssistantContent, AssistantEntry, DataPart, ENTRY_FORMAT, Entry, ImageType, InterruptReason,
    MAX_TOOL_IMAGE_BYTES, Origin, ProviderCall, ReasoningBlock, RoundEnd, StoredEntry,
    ToolCallBlock, ToolImage, ToolImageError, ToolOutcome, ToolResultEntry, TranscriptError,
    UserContent, UserEntry, decode_entries, derive_title, encode_entries, mint_call_id,
};
pub use transport::Transport;
pub use ui_message::{
    AssistantPart, NoticeCode, ShownImage, ToolPart, ToolState, UiMessage, UserPart,
    derive_ui_messages,
};
pub use usage::{PriceTier, Pricing, Rates, TokenUsage};
