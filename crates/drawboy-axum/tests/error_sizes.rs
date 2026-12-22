//! Every public error is small enough to return: `clippy::result_large_err` reports a host's own
//! function that returns one of 128 bytes or more, and a host under `-D warnings` then fails on a
//! type it did not write.

use drawboy::{
    ClientGone, FoldError, HttpError, InteractionError, InvalidAnswer, InvalidMemorySettings,
    ManagementError, ProviderFailure, ToolError, ToolSetError, TranscriptError,
};
use drawboy_axum::ApiError;
use drawboy_host::{
    AnswerError, CompactError, HostRefusal, MemoryError, ProviderError, SessionError, StoreError,
    TurnRefusal,
};

/// Where the lint begins.
const LARGE: usize = 128;

macro_rules! sizes {
    ($($error:ty),+ $(,)?) => { [$((stringify!($error), size_of::<$error>())),+] };
}

#[test]
fn no_public_error_is_large_to_return() {
    let large: Vec<(&str, usize)> = sizes![
        AnswerError,
        ApiError,
        ClientGone,
        CompactError,
        FoldError,
        HostRefusal,
        HttpError,
        InteractionError,
        InvalidAnswer,
        InvalidMemorySettings,
        ManagementError,
        MemoryError,
        ProviderError,
        ProviderFailure,
        SessionError,
        StoreError,
        ToolError,
        ToolSetError,
        TranscriptError,
        TurnRefusal,
    ]
    .into_iter()
    .filter(|(_, size)| *size >= LARGE)
    .collect();
    assert_eq!(large, []);
}
