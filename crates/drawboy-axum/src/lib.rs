//! drawboy's axum adapter: the protocol's REST surface (docs/PROTOCOL.md §7) over the
//! [`drawboy_host`] runtime, as two routers the host mounts behind its own authentication.
//!
//! - [`chat_router`] — turns (SSE), sessions, cancels, interaction answers, status. Every route
//!   acts for the [`Principal`](drawboy_host::Principal) the host's middleware put on the
//!   request as an extension, and touches only that principal's sessions; a request without
//!   one is refused with `401`.
//! - [`admin_router`] — provider configuration and durable memory: operator territory, mounted
//!   behind the host's operator authorization.
//!
//! ```ignore
//! let assistant = Assistant::builder(MyHost).sessions(...).providers(...).memories(...).build();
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
use axum::routing::{delete, get, post, put};
use drawboy_host::Assistant;

pub use caller::Caller;
pub use error::ApiError;

/// The response header naming the protocol version, on every response.
pub const PROTOCOL_HEADER: &str = "x-drawboy-protocol";
pub const PROTOCOL_VERSION: &str = "4";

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

/// Provider configuration, the models offered to users, and durable memory — for operators.
pub fn admin_router(assistant: Assistant) -> Router {
    Router::new()
        .route("/config", get(admin::config).put(admin::save_provider))
        .route("/config/state", put(admin::set_state))
        .route("/config/offered", put(admin::offer_models))
        .route(
            "/config/providers/{provider}",
            delete(admin::delete_provider),
        )
        .route("/config/test", post(admin::test_provider))
        .route("/config/resolve", post(admin::resolve_model))
        .route("/config/models", post(admin::list_models))
        .route("/memory/policy", get(admin::policy).put(admin::put_policy))
        .route("/memories", get(admin::memories).post(admin::create_memory))
        .route(
            "/memories/{id}",
            put(admin::update_memory).delete(admin::delete_memory),
        )
        .layer(DefaultBodyLimit::max(SMALL_BODY))
        .layer(map_response(stamp_protocol))
        .with_state(assistant)
}

async fn stamp_protocol(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(PROTOCOL_HEADER, HeaderValue::from_static(PROTOCOL_VERSION));
    response
}
