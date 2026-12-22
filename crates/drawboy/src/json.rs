//! JSON reading helpers.

use serde::{Deserialize, Deserializer};

/// Read an optional field that tells *absent* from `null`: absent is `None` (with
/// `#[serde(default)]`), and whatever stands there — a `null` too — is read as `T`.
pub(crate) fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}
