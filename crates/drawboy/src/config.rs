//! The model a turn runs on: everything the assistant needs to reach it.
//!
//! A host names one in code or reads it from the environment ([`ModelConfig::from_env`]); a
//! deployment whose operator manages providers assembles it from what they stored.

use serde::{Deserialize, Serialize};

use crate::api_key::ApiKey;
use crate::id::{InvalidId, check_provider_id};
use crate::model::{ModelFacts, ModelProfile, ModelSettings, resolve_model};
use crate::provider::{Missing, ProviderKind};

/// How hard a reasoning model thinks: the operator's setting, sent where the provider takes one
/// (OpenAI `reasoning.effort`, Anthropic `output_config.effort`). Unset leaves the provider's
/// default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl ReasoningEffort {
    pub const ALL: [ReasoningEffort; 6] = [
        ReasoningEffort::Minimal,
        ReasoningEffort::Low,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
        ReasoningEffort::Xhigh,
        ReasoningEffort::Max,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ReasoningEffort::Minimal => "minimal",
            ReasoningEffort::Low => "low",
            ReasoningEffort::Medium => "medium",
            ReasoningEffort::High => "high",
            ReasoningEffort::Xhigh => "xhigh",
            ReasoningEffort::Max => "max",
        }
    }

    /// Parse a level name (case-insensitive); unknown names are `None`.
    pub fn parse(level: &str) -> Option<Self> {
        let level = level.trim().to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|effort| effort.as_str() == level)
    }
}

/// Everything a turn needs to reach its model: the provider, the credential, the model id, the
/// endpoint, the stored [`ModelSettings`], and the model's [`ModelProfile`] — resolved once when
/// the configuration is built and frozen here, so a catalog refresh never changes a running
/// deployment's requests.
#[derive(Clone, Debug)]
pub struct ModelConfig {
    provider: String,
    provider_label: String,
    kind: ProviderKind,
    api_key: ApiKey,
    model: String,
    base_url: Option<String>,
    settings: ModelSettings,
    profile: ModelProfile,
}

impl ModelConfig {
    /// The model `model` of a provider of `kind`, at that kind's own endpoint. `api_key` is empty
    /// where the provider needs none.
    pub fn new(kind: ProviderKind, api_key: impl Into<ApiKey>, model: impl Into<String>) -> Self {
        let model = model.into();
        let settings = ModelSettings::default();
        Self {
            provider: kind.id().to_owned(),
            provider_label: kind.label().to_owned(),
            kind,
            api_key: api_key.into(),
            profile: resolve_model(kind, &model, &settings),
            model,
            base_url: None,
            settings,
        }
    }

    /// Reach the provider at `base_url`; a blank one is the kind's own endpoint.
    pub fn with_base_url(mut self, base_url: impl AsRef<str>) -> Self {
        let base_url = base_url.as_ref().trim().trim_end_matches('/');
        self.base_url = (!base_url.is_empty()).then(|| base_url.to_owned());
        self
    }

    /// Run the model under `settings` — the operator's choices, and what the provider reported
    /// ([`crate::probe_model`]) — its profile resolved anew.
    pub fn with_settings(mut self, settings: ModelSettings) -> Self {
        self.profile = resolve_model(self.kind, &self.model, &settings);
        self.settings = settings;
        self
    }

    /// Name the provider: its id, which a model's choice id and a reply's origin hold, and what
    /// people read for it. Without this, both are its kind's. Refused where `id` can be no
    /// provider's ([`check_provider_id`]).
    pub fn with_provider(
        mut self,
        id: impl Into<String>,
        label: impl Into<String>,
    ) -> Result<Self, InvalidId> {
        let id = id.into();
        check_provider_id(&id)?;
        self.provider = id;
        self.provider_label = label.into();
        Ok(self)
    }

    /// The provider's id.
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// What people read for the provider.
    pub fn provider_label(&self) -> &str {
        &self.provider_label
    }

    /// What the provider speaks.
    pub fn kind(&self) -> ProviderKind {
        self.kind
    }

    /// The provider's API key, empty where it needs none.
    pub fn api_key(&self) -> &ApiKey {
        &self.api_key
    }

    /// The model id sent on every request.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The endpoint, where it is not the kind's own.
    pub fn base_url(&self) -> Option<&str> {
        self.base_url.as_deref()
    }

    /// What the deployment stores about the model: the operator's choices and the provider's
    /// report.
    pub fn settings(&self) -> &ModelSettings {
        &self.settings
    }

    /// The model's resolved capabilities, limits, and prices.
    pub fn profile(&self) -> &ModelProfile {
        &self.profile
    }

    /// The reasoning effort requests carry: the operator's, where the model accepts that level
    /// ([`ModelProfile::supports_effort`]); `None` leaves the provider's default.
    pub fn reasoning_effort(&self) -> Option<ReasoningEffort> {
        self.settings
            .reasoning_effort
            .filter(|effort| self.profile.supports_effort(*effort))
    }

    /// Read the configuration from `{prefix}_*` env vars. `None` (feature off) when
    /// `{prefix}_PROVIDER` is unset or blank; an unknown provider id or a missing required API
    /// key also disables the feature, with a warning naming the fix (misconfig must be visible,
    /// never a silent quiet-different-behavior boot).
    pub fn from_env(prefix: &str) -> Option<Self> {
        let var = |suffix: &str| env_trimmed(&format!("{prefix}_{suffix}"));

        let provider = var("PROVIDER")?;
        let Some(kind) = ProviderKind::from_id(&provider) else {
            let known = ProviderKind::ALL
                .iter()
                .map(|kind| kind.id())
                .collect::<Vec<_>>()
                .join(", ");
            tracing::warn!(
                value = %provider,
                "unknown {prefix}_PROVIDER (expected one of: {known}); the assistant stays disabled"
            );
            return None;
        };

        let api_key = ApiKey::from(var("API_KEY").unwrap_or_default());
        let base_url = var("BASE_URL");
        let model = var("MODEL").unwrap_or_else(|| kind.default_model());
        if let Some(missing) = kind.missing(&api_key, base_url.as_deref(), &model) {
            let variable = match missing {
                Missing::ApiKey => "API_KEY",
                Missing::Endpoint => "BASE_URL",
                Missing::Model => "MODEL",
            };
            tracing::warn!(
                provider = kind.id(),
                "{prefix}_PROVIDER is set but {prefix}_{variable} is missing; the assistant stays disabled"
            );
            return None;
        }

        let context_window = var("CONTEXT_WINDOW").and_then(|raw| match raw.parse::<u32>() {
            Ok(window) if window > 0 => Some(window),
            _ => {
                tracing::warn!(
                    value = %raw,
                    "ignoring invalid {prefix}_CONTEXT_WINDOW (want a positive integer of tokens)"
                );
                None
            }
        });

        let reasoning_effort = var("REASONING_EFFORT").and_then(|raw| {
            let parsed = ReasoningEffort::parse(&raw);
            if parsed.is_none() {
                tracing::warn!(
                    value = %raw,
                    "ignoring invalid {prefix}_REASONING_EFFORT (want minimal, low, medium, high, xhigh, or max)"
                );
            }
            parsed
        });
        let config = Self::new(kind, api_key, model).with_settings(ModelSettings {
            context_window,
            vision: var("VISION")
                .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes")),
            reasoning_effort,
            facts: ModelFacts::default(),
        });
        Some(config.with_base_url(base_url.unwrap_or_default()))
    }
}

/// A trimmed, non-empty env var.
fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_is_named_by_an_id_a_choice_can_hold() {
        let config = || ModelConfig::new(ProviderKind::OpenaiCompatible, "", "qwen3-32b");
        let named = config().with_provider("gateway", "Our gateway").unwrap();
        assert_eq!(
            (named.provider(), named.provider_label()),
            ("gateway", "Our gateway")
        );
        for id in ["", "our/gateway", "gate\nway", &"g".repeat(129)] {
            assert!(config().with_provider(id, "Our gateway").is_err(), "{id:?}");
        }
    }
}
