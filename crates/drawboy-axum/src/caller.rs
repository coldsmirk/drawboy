//! Who a chat request acts for.

use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::request::Parts;
use drawboy_host::Principal;

use crate::error::ApiError;

/// The [`Principal`] the host's authentication middleware put on the request (as a request
/// extension). A request without one is refused: a missing middleware must fail closed.
pub struct Caller(pub Principal);

impl<S: Send + Sync> FromRequestParts<S> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, ApiError> {
        parts
            .extensions
            .get::<Principal>()
            .cloned()
            .map(Caller)
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "unauthenticated",
                    "the request carries no authenticated principal",
                )
            })
    }
}
