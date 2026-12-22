//! Provider failures, classified.
//!
//! A failed provider request is a value with a machine-readable [`FailureClass`] — decided at the
//! transport boundary from the HTTP status and the provider's structured error body, never by
//! scanning prose where structure exists — so the turn loop can decide what to do (retry, fold
//! and retry, give up) and the client can localize what happened. The provider's own message is
//! kept only as [`ProviderFailure::detail`], for logs: it is not display copy, and it may carry
//! upstream internals a user should not see.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// What kind of failure a provider request met.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FailureClass {
    /// The request exceeded the model's context window.
    ContextOverflow,
    /// The provider rate-limited the caller (HTTP 429 without a quota verdict).
    RateLimited,
    /// The provider is overloaded (HTTP 529, Anthropic `overloaded_error`, …).
    Overloaded,
    /// The provider failed internally (HTTP 5xx).
    ServerError,
    /// The request or its stream timed out.
    Timeout,
    /// The connection failed or dropped.
    Network,
    /// The credentials were rejected (HTTP 401).
    Authentication,
    /// The credentials lack access to the model or feature (HTTP 403).
    PermissionDenied,
    /// The account is out of quota or credit.
    QuotaExceeded,
    /// The provider refused the request as malformed (other HTTP 4xx).
    InvalidRequest,
    /// The provider's safety system refused the request or its output.
    ContentFiltered,
    /// The provider ended the stream without producing anything.
    EmptyResponse,
    /// The stream ended without the provider's terminal record — the output may be incomplete.
    Truncated,
    /// Anything else.
    Other,
}

impl FailureClass {
    /// Whether retrying the same request may succeed. A retry is only ever attempted when the
    /// failed request produced no output yet (the turn loop's rule), so a transient class is
    /// retried whole. A context overflow is recoverable by folding the context instead — a
    /// different remedy, so it does not count here.
    pub fn is_transient(self) -> bool {
        matches!(
            self,
            FailureClass::RateLimited
                | FailureClass::Overloaded
                | FailureClass::ServerError
                | FailureClass::Timeout
                | FailureClass::Network
                | FailureClass::EmptyResponse
                | FailureClass::Truncated
        )
    }

    /// What happened, in English: for logs and for whoever diagnoses. A view speaks by the code.
    pub fn message(self) -> &'static str {
        match self {
            FailureClass::ContextOverflow => {
                "the conversation no longer fits the model's context window"
            }
            FailureClass::RateLimited => "the model provider is rate-limiting requests",
            FailureClass::Overloaded => "the model provider is overloaded",
            FailureClass::ServerError => "the model provider had an internal error",
            FailureClass::Timeout => "the model provider stopped responding",
            FailureClass::Network => "the connection to the model provider failed",
            FailureClass::Authentication => {
                "the model provider rejected the configured credentials"
            }
            FailureClass::PermissionDenied => {
                "the configured credentials have no access to this model"
            }
            FailureClass::QuotaExceeded => "the model provider account is out of quota or credit",
            FailureClass::InvalidRequest => "the model provider rejected the request",
            FailureClass::ContentFiltered => {
                "the model provider's content filter blocked this reply"
            }
            FailureClass::EmptyResponse => "the model returned no content",
            FailureClass::Truncated => "the connection cut the model's reply off",
            FailureClass::Other => "the model call failed",
        }
    }

    /// The machine-readable code (PROTOCOL.md §3.2 `error.code`).
    pub fn code(self) -> &'static str {
        match self {
            FailureClass::ContextOverflow => "context_overflow",
            FailureClass::RateLimited => "rate_limited",
            FailureClass::Overloaded => "overloaded",
            FailureClass::ServerError => "server_error",
            FailureClass::Timeout => "timeout",
            FailureClass::Network => "network",
            FailureClass::Authentication => "authentication",
            FailureClass::PermissionDenied => "permission_denied",
            FailureClass::QuotaExceeded => "quota_exceeded",
            FailureClass::InvalidRequest => "invalid_request",
            FailureClass::ContentFiltered => "content_filtered",
            FailureClass::EmptyResponse => "empty_response",
            FailureClass::Truncated => "truncated",
            FailureClass::Other => "other",
        }
    }
}

/// One failed provider request.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProviderFailure {
    pub class: FailureClass,
    /// The HTTP status, when the failure came with one.
    pub status: Option<u16>,
    /// How long the provider asked the caller to wait (`Retry-After`), when it said.
    pub retry_after: Option<Duration>,
    /// The provider's own message, for logs only (see the module docs).
    pub detail: String,
}

impl ProviderFailure {
    pub fn new(class: FailureClass, detail: impl Into<String>) -> Self {
        Self {
            class,
            status: None,
            retry_after: None,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for ProviderFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(status) => write!(f, "{} (HTTP {status}): {}", self.class.code(), self.detail),
            None => write!(f, "{}: {}", self.class.code(), self.detail),
        }
    }
}

impl std::error::Error for ProviderFailure {}
