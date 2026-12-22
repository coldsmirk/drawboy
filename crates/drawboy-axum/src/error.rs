//! Every failure in the protocol's one error shape — `{"error": {"code", "message"}}` — and the
//! extractors whose rejections answer in it.

use std::borrow::Cow;
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, OptionalFromRequest, Query, Request};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use drawboy_host::store::StoreError;
use drawboy_host::{
    AnswerError, CompactError, HostRefusal, HostRefusalKind, MemoryError, ProviderError,
    SessionError, TurnRefusal,
};
use serde::de::DeserializeOwned;
use serde_json::json;

/// One failed request.
#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: Cow<'static, str>,
    message: String,
    /// What `Retry-After` says, where a host said when to ask again.
    retry_after: Option<Duration>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            retry_after: None,
        }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", message)
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(json!({ "error": { "code": self.code, "message": self.message } }));
        let mut response = (self.status, body).into_response();
        if let Some(delay) = self.retry_after {
            // Whole seconds, never fewer than asked for.
            let seconds = delay
                .as_secs()
                .saturating_add(u64::from(delay.subsec_nanos() > 0));
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        response
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        tracing::error!(%error, "a store operation failed");
        match error {
            StoreError::Transient(_) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "storage_unavailable",
                "storage is temporarily unavailable",
            ),
            // Only a transient failure is worth asking again.
            _ => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                "storage refused the request",
            ),
        }
    }
}

fn not_configured() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "not_configured",
        "the assistant is not configured",
    )
}

fn model_unavailable(id: &str) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "model_unavailable",
        format!("the model '{id}' is not offered"),
    )
}

fn shutting_down() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "shutting_down",
        "the assistant is shutting down",
    )
}

fn busy(message: &str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "session_busy", message)
}

fn unreadable(detail: &str) -> ApiError {
    tracing::error!(detail, "a session's transcript cannot be read");
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "unreadable_session",
        "this session's transcript cannot be read by this server version",
    )
}

fn internal(message: &str) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
}

/// A host's refusal goes out in its own code and words; its fault as `503 host_unavailable`, which
/// says nothing of what failed.
impl From<HostRefusal> for ApiError {
    fn from(refusal: HostRefusal) -> Self {
        let status = match refusal.kind() {
            HostRefusalKind::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
            HostRefusalKind::Forbidden => StatusCode::FORBIDDEN,
            HostRefusalKind::Conflict => StatusCode::CONFLICT,
            HostRefusalKind::TooManyRequests => StatusCode::TOO_MANY_REQUESTS,
            _ => StatusCode::SERVICE_UNAVAILABLE,
        };
        Self {
            status,
            code: refusal.code().to_owned().into(),
            message: refusal.message().to_owned(),
            retry_after: refusal.retry_after(),
        }
    }
}

impl From<TurnRefusal> for ApiError {
    fn from(refusal: TurnRefusal) -> Self {
        match refusal {
            TurnRefusal::NotConfigured => not_configured(),
            TurnRefusal::ModelUnavailable(id) => model_unavailable(&id),
            TurnRefusal::ShuttingDown => shutting_down(),
            TurnRefusal::Invalid(message) => Self::invalid(message),
            TurnRefusal::NotFound => Self::not_found("no such session"),
            TurnRefusal::Busy => busy("a turn is already running for this session"),
            TurnRefusal::Unreadable(detail) => unreadable(&detail),
            TurnRefusal::Store(error) => error.into(),
            TurnRefusal::Host(refusal) => refusal.into(),
            TurnRefusal::InvalidTools(_) => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "invalid_tools",
                "the turn's tools are invalid; the server's log says which",
            ),
            TurnRefusal::Cancelled => Self::new(
                StatusCode::CONFLICT,
                "cancelled",
                "the turn was stopped before it began",
            ),
            _ => internal("the turn failed to start"),
        }
    }
}

impl From<SessionError> for ApiError {
    fn from(error: SessionError) -> Self {
        match error {
            SessionError::NotFound => Self::not_found("no such session"),
            SessionError::NotATurnBoundary => {
                Self::invalid("since must be a turn's first position (a turn_start position)")
            }
            SessionError::Unreadable(detail) => unreadable(&detail),
            SessionError::Store(error) => error.into(),
            _ => internal("the session could not be read"),
        }
    }
}

impl From<CompactError> for ApiError {
    fn from(error: CompactError) -> Self {
        match error {
            CompactError::NotConfigured => not_configured(),
            CompactError::ModelUnavailable(id) => model_unavailable(&id),
            CompactError::ShuttingDown => shutting_down(),
            CompactError::NotFound => Self::not_found("no such session"),
            CompactError::Busy => busy("a turn is running for this session"),
            CompactError::Unreadable(detail) => unreadable(&detail),
            CompactError::Store(error) => error.into(),
            CompactError::Host(refusal) => refusal.into(),
            _ => internal("the compaction failed unexpectedly"),
        }
    }
}

impl From<AnswerError> for ApiError {
    fn from(error: AnswerError) -> Self {
        match error {
            AnswerError::NotFound => Self::not_found("no such session"),
            AnswerError::Stale => Self::new(
                StatusCode::CONFLICT,
                "stale_interaction",
                "no card with this id is waiting (answered already, or its turn ended)",
            ),
            AnswerError::Invalid(message) => Self::invalid(message),
            AnswerError::Store(error) => error.into(),
            _ => internal("the answer could not be delivered"),
        }
    }
}

impl From<ProviderError> for ApiError {
    fn from(error: ProviderError) -> Self {
        match error {
            ProviderError::Invalid(message) => Self::invalid(message),
            ProviderError::Conflict => {
                Self::new(StatusCode::CONFLICT, "config_conflict", error.to_string())
            }
            ProviderError::Store(error) => error.into(),
            _ => internal("the configuration could not be changed"),
        }
    }
}

impl From<MemoryError> for ApiError {
    fn from(error: MemoryError) -> Self {
        match error {
            MemoryError::Invalid(message) => Self::invalid(message),
            MemoryError::CapExceeded { count, cap } => Self::new(
                StatusCode::CONFLICT,
                "memory_full",
                format!(
                    "this scope already holds {count}/{cap} enabled entries; retire some or raise the cap"
                ),
            ),
            MemoryError::NotFound => Self::not_found("no such memory entry"),
            MemoryError::Host(refusal) => refusal.into(),
            MemoryError::Store(error) => error.into(),
            _ => internal("the memory could not be changed"),
        }
    }
}

/// A JSON request body; its rejections answer in the protocol's error shape. As an `Option`, a
/// request without a `Content-Type` has none (one that declares a type must be JSON).
pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        <Json<T> as FromRequest<S>>::from_request(request, state)
            .await
            .map(|Json(value)| Body(value))
            .map_err(json_rejection)
    }
}

impl<T: DeserializeOwned, S: Send + Sync> OptionalFromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Option<Self>, ApiError> {
        <Json<T> as OptionalFromRequest<S>>::from_request(request, state)
            .await
            .map(|body| body.map(|Json(value)| Body(value)))
            .map_err(json_rejection)
    }
}

fn json_rejection(rejection: JsonRejection) -> ApiError {
    let status = rejection.status();
    let code = match &rejection {
        JsonRejection::MissingJsonContentType(_) => "unsupported_media_type",
        _ if status == StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
        _ => "invalid_request",
    };
    ApiError::new(status, code, rejection.body_text())
}

/// Query parameters; their rejections answer in the protocol's error shape.
pub struct Params<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Params<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(value)| Params(value))
            .map_err(|rejection: QueryRejection| ApiError::invalid(rejection.body_text()))
    }
}
