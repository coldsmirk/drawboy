//! One conversion point from sqlx failures onto the port error.

use drawboy_axum::StoreError;

pub(crate) fn store_error(error: impl std::fmt::Display) -> StoreError {
    StoreError(error.to_string())
}
