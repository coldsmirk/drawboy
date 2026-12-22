//! Ids a caller mints: opaque strings, compared by equality, that are kept and echoed — so bounded,
//! and free of control characters.

use std::fmt;

/// Ceiling on a caller-minted id, in characters.
const MAX_ID_CHARS: usize = 128;

/// Why an id cannot be one, in words for whoever gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidId(String);

impl fmt::Display for InvalidId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidId {}

/// Check `id`, named `field` where it is wrong. The rule of every id drawboy is given, public for
/// `drawboy-host` alone.
#[doc(hidden)]
pub fn check_id(field: &str, id: &str) -> Result<(), InvalidId> {
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS || id.chars().any(char::is_control) {
        return Err(InvalidId(format!(
            "{field} must be a non-empty string of at most {MAX_ID_CHARS} characters without \
             control characters"
        )));
    }
    Ok(())
}

/// Check the id an operator or a host gives a provider: a model's choice id is the provider's, a
/// slash, and the model's, so a provider's holds none.
pub fn check_provider_id(id: &str) -> Result<(), InvalidId> {
    check_id("a provider's id", id)?;
    if id.contains('/') {
        return Err(InvalidId(
            "a provider's id holds no '/': it ends where a model's begins".to_owned(),
        ));
    }
    Ok(())
}
