//! The drawboy host runtime: everything between an authenticated request and the drawboy core,
//! independent of any web framework.
//!
//! A deployment implements the storage ports ([`store`]; `drawboy-postgres` ships them for
//! Postgres, the `in-memory` feature ships single-process ones) and the [`Host`] trait, which decides
//! what each turn runs with: its prompt, its tools, its limits, or that it may not run. This crate
//! owns the rest:
//!
//! - **The turn lifecycle** ([`Assistant::start_turn`]): one turn per session across replicas
//!   under a fenced, heartbeat-renewed lease; record-before-execute checkpoints; a single
//!   commit before the terminal frame, replayed in the background when the store is down;
//!   cancellation (the user's, a successor's, the server's shutdown); panic isolation.
//! - **Sessions**: owner-scoped reads (whole, or one turn back via `since`), lists, search,
//!   deletion, manual compaction, cross-replica interaction answers and cancels ([`Relay`]).
//! - **Models** ([`Models`]): one the host names, or the providers an operator manages
//!   ([`ProviderService`]): configuration as runtime state, model probes, connection tests, model
//!   listings, and the models offered to users ([`ModelChoice`]) beside the default.
//! - **Memory** ([`MemoryService`]): the policy, the entries, and the `remember` /
//!   `forget_memory` tools.
//!
//! An HTTP adapter (`drawboy-axum`) maps these onto routes; authentication stays the host's:
//! every chat-side call takes the [`Principal`] the host's middleware established.

mod host;
mod memory;
mod models;
mod principal;
mod providers;
mod refusal;
mod runtime;
pub mod store;

#[cfg(feature = "in-memory")]
pub mod in_memory;

#[cfg(feature = "conformance")]
pub mod conformance;

pub use host::{Host, HostContext, TurnContext, TurnSetup};
pub use memory::{
    ForgetMemory, MemoryDraft, MemoryError, MemoryScopes, MemoryService, MemoryTools, Remember,
};
pub use models::{ManagedModels, Models};
pub use principal::Principal;
pub use providers::{
    ConnectionTest, ModelChoice, OfferDraft, OfferedView, ProviderDraft, ProviderError,
    ProviderKindInfo, ProviderOverview, ProviderService, ProviderView, ResolvedModel,
    SavedProvider,
};
pub use refusal::{HostRefusal, HostRefusalKind};
pub use runtime::{
    AnswerError, AnswerOutcome, Assistant, AssistantBuilder, Attachment, ChatRequest, CompactError,
    CompactRequest, Compaction, ContextGauge, LeaseConfig, Limits, RelaySink, SessionError,
    SessionView, Status, TurnRefusal, TurnStream,
};
pub use store::{
    CancelOutcome, DeleteOutcome, LocalRelay, NoUsage, Relay, SessionCursor, SessionSearchHit,
    SessionSummary, StoreError,
};
