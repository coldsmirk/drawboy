//! A provider's API key.

use std::fmt;

/// A provider's API key, empty where it needs none. A secret: its `Debug` never prints it, so
/// whatever holds one may be logged, and reading it is always spelt out ([`Self::expose`]). The
/// whitespace around a pasted key is none of it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    pub fn new(key: impl AsRef<str>) -> Self {
        Self(key.as_ref().trim().to_owned())
    }

    /// The key itself, to authenticate with or to store.
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.is_empty() {
            "ApiKey(none)"
        } else {
            "ApiKey(***)"
        })
    }
}

impl From<String> for ApiKey {
    fn from(key: String) -> Self {
        Self::new(key)
    }
}

impl From<&str> for ApiKey {
    fn from(key: &str) -> Self {
        Self::new(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ModelConfig, ProviderKind};

    #[test]
    fn no_debug_prints_a_key() {
        let config = ModelConfig::new(ProviderKind::Deepseek, " sk-secret\n", "deepseek-v4-pro");
        assert_eq!(config.api_key().expose(), "sk-secret");
        for shown in [
            format!("{:?}", config.api_key()),
            format!("{config:?}"),
            format!("{config:#?}"),
        ] {
            assert!(shown.contains("ApiKey(***)"), "{shown}");
            assert!(!shown.contains("secret"), "{shown}");
        }
        assert_eq!(format!("{:?}", ApiKey::default()), "ApiKey(none)");
    }
}
