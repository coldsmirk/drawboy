//! drawboy's axum adapter: the protocol's REST surface (docs/PROTOCOL.md §7) over the
//! [`drawboy_host`] runtime, as two routers the host mounts behind its own authentication.
//!
//! - [`chat_router`] — turns (SSE), sessions, cancels, interaction answers, status. Every route
//!   acts for the [`Principal`](drawboy_host::Principal) the host's middleware put on the
//!   request as an extension, and touches only that principal's sessions; a request without
//!   one is refused with `401`.
//! - [`admin_router`] — the providers an operator manages, and durable memory: operator territory,
//!   mounted behind the host's operator authorization.
//!
//! ```ignore
//! let assistant = Assistant::builder(MyHost, sessions, Models::managed(providers))
//!     .memory(memories)
//!     .build();
//! let app = Router::new()
//!     .nest("/assistant", drawboy_axum::chat_router(assistant.clone()).layer(my_auth))
//!     .nest("/assistant/admin", drawboy_axum::admin_router(assistant).layer(my_admin_auth));
//! ```
//!
//! Every response carries the protocol version (`x-drawboy-protocol`) — errors included, so a
//! client tells drawboy's own refusal from a gateway's. Every error answers
//! `{"error": {"code", "message"}}`; request bodies are limited by the runtime's
//! [`Limits`](drawboy_host::Limits).

mod admin;
mod caller;
mod dto;
mod error;
mod sessions;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::HeaderValue;
use axum::middleware::map_response;
use axum::response::Response;
use axum::routing::{get, post};
use drawboy_host::Assistant;

pub use caller::Caller;
pub use error::ApiError;

/// The response header naming the protocol version, on every response.
pub const PROTOCOL_HEADER: &str = "x-drawboy-protocol";
pub const PROTOCOL_VERSION: &str = "5";

/// The body limit of every route but `POST /chat`.
const SMALL_BODY: usize = 64 * 1024;

/// Turns, sessions, cancels, interaction answers, and status — for the principal on each
/// request.
pub fn chat_router(assistant: Assistant) -> Router {
    let chat_body = assistant.limits().max_chat_body_bytes();
    Router::new()
        .route(
            "/chat",
            post(sessions::chat).layer(DefaultBodyLimit::max(chat_body)),
        )
        .route("/status", get(sessions::status))
        .route("/sessions", get(sessions::list))
        .route(
            "/sessions/{id}",
            get(sessions::detail).delete(sessions::delete),
        )
        .route(
            "/sessions/{id}/messages/{message_id}",
            get(sessions::message),
        )
        .route("/sessions/{id}/compact", post(sessions::compact))
        .route("/sessions/{id}/cancel", post(sessions::cancel))
        .route(
            "/sessions/{id}/interactions/{interaction_id}",
            post(sessions::answer),
        )
        .layer(DefaultBodyLimit::max(SMALL_BODY))
        .layer(map_response(stamp_protocol))
        .with_state(assistant)
}

/// What an operator manages of the assistant, as far as it has it: the providers and the models
/// offered to users, where the host leaves them to an operator, and durable memory, where it is
/// kept. Routes of what the assistant does not have are not there.
pub fn admin_router(assistant: Assistant) -> Router {
    let mut router = Router::new();
    if let Some(providers) = assistant.providers() {
        router = router.merge(admin::provider_routes(providers.clone()));
    }
    if let Some(memory) = assistant.memory() {
        router = router.merge(admin::memory_routes(memory.clone()));
    }
    router
        .layer(DefaultBodyLimit::max(SMALL_BODY))
        .layer(map_response(stamp_protocol))
}

async fn stamp_protocol(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(PROTOCOL_HEADER, HeaderValue::from_static(PROTOCOL_VERSION));
    response
}
