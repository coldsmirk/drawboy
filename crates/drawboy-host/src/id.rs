//! Ids a caller mints: opaque strings, compared by equality, that are kept and echoed — so bounded,
//! and free of control characters.

/// Ceiling on a caller-minted id, in characters.
const MAX_ID_CHARS: usize = 128;

/// Check `id`, named `field` where it is wrong.
pub(crate) fn check_id(field: &str, id: &str) -> Result<(), String> {
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS || id.chars().any(char::is_control) {
        return Err(format!(
            "{field} must be a non-empty string of at most {MAX_ID_CHARS} characters without \
             control characters"
        ));
    }
    Ok(())
}
