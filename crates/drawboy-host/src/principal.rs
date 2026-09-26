//! Who a request acts for.

use serde::{Deserialize, Serialize};

/// The authenticated caller a request acts for, as the host's own middleware established it.
/// drawboy never authenticates anyone: the host decides who a request is, and drawboy scopes
/// what it touches by that answer — a principal sees, continues, cancels, and deletes only its
/// own sessions. Single-user hosts use one fixed principal.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Principal(String);

impl Principal {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn id(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Principal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
