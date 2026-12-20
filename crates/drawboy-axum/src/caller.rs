//! Who a chat request acts for, and what the host established of it.

use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::request::Parts;
use drawboy_host::{HostContext, Principal};

use crate::error::ApiError;

/// The [`Principal`] the host's authentication middleware put on the request (as a request
/// extension), and the [`HostContext`] it put beside it — the empty context where it put
/// none. A request without a principal is refused: a missing middleware must fail closed.
pub struct Caller {
    pub principal: Principal,
    pub host_context: HostContext,
}

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, ApiError> {
        let host_context = parts
            .extensions
            .get::<HostContext>()
            .cloned()
            .unwrap_or_default();
        parts
            .extensions
            .get::<Principal>()
            .cloned()
            .map(|principal| Caller {
                principal,
                host_context,
            })
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "unauthenticated",
                    "the request carries no authenticated principal",
                )
            })
    }
}
