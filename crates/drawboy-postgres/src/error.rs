//! sqlx failures, classified by what retrying can do about them.

use drawboy_host::store::StoreError;

/// Transient: the connection or the server's momentary state (connection exceptions, a
/// serialization failure or deadlock, exhausted resources, a server shutting down or starting up,
/// a lock not available, the pool timing out). Permanent: everything the request itself caused.
pub(crate) fn store_error(error: sqlx::Error) -> StoreError {
    let transient = match &error {
        sqlx::Error::Database(database) => database.code().is_some_and(|code| {
            code.starts_with("08")
                || code.starts_with("53")
                || code.starts_with("57P")
                || matches!(code.as_ref(), "40001" | "40P01" | "55P03")
        }),
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        _ => false,
    };
    if transient {
        StoreError::Transient(error.to_string())
    } else {
        StoreError::Permanent(error.to_string())
    }
}

/// A stored value this build cannot read.
pub(crate) fn corrupt(what: &str, detail: impl std::fmt::Display) -> StoreError {
    StoreError::Permanent(format!("a stored {what} is unreadable: {detail}"))
}
