//! Provider configuration: everything the assistant needs to reach its LLM vendor.
//!
//! Hosts usually assemble this from their own stored configuration (the drawboy-axum provider
//! suite does); [`AssistantConfig::from_env`] is the env bootstrap for fresh installs and small
//! hosts, reading `{PREFIX}_PROVIDER` / `_API_KEY` / `_MODEL` / `_BASE_URL` / `_CONTEXT_WINDOW`
//! / `_VISION` / `_REASONING_EFFORT` under a host-chosen prefix (heddle passes
//! `HEDDLE_ASSISTANT`, the example host `DRAWBOY`) — the "configured → enabled, unset → off"
//! pattern.

use serde::{Deserialize, Serialize};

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
#[derive(Clone)]
pub struct AssistantConfig {
    /// Which vendor to speak to.
    pub kind: ProviderKind,
    /// The provider API key. Empty for providers that need none (Ollama). Never serialized,
    /// never returned by any API.
    pub api_key: String,
    /// The model id sent on every request (defaulting to the provider's flagship).
    pub model: String,
    /// Endpoint override; `None` uses the provider's default.
    pub base_url: Option<String>,
    /// What the deployment stores about the model: the operator's choices and the provider's
    /// report.
    pub settings: ModelSettings,
    /// The model's resolved capabilities, limits, and prices.
    pub profile: ModelProfile,
}

/// Redacted: this config threads through host state into every handler — a future
/// `tracing::debug!(?config)` must not print the provider key.
impl std::fmt::Debug for AssistantConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssistantConfig")
            .field("kind", &self.kind)
            .field("api_key", &if self.api_key.is_empty() { "" } else { "***" })
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .field("settings", &self.settings)
            .field("profile", &self.profile)
            .finish()
    }
}

impl AssistantConfig {
    /// Build a configuration, resolving the model's profile from `settings` and the model data
    /// now (see [`resolve_model`]).
    pub fn resolve(
        kind: ProviderKind,
        api_key: impl Into<String>,
        model: impl Into<String>,
        base_url: Option<String>,
        settings: ModelSettings,
    ) -> Self {
        let model = model.into();
        let profile = resolve_model(kind, &model, &settings);
        Self {
            kind,
            api_key: api_key.into(),
            model,
            base_url: base_url
                .map(|url| url.trim().trim_end_matches('/').to_owned())
                .filter(|url| !url.is_empty()),
            settings,
            profile,
        }
    }

    /// The same configuration under new settings — the operator's edit, or the provider's
    /// fresh report ([`crate::probe_model`]) — re-resolved.
    pub fn with_settings(self, settings: ModelSettings) -> Self {
        Self::resolve(self.kind, self.api_key, self.model, self.base_url, settings)
    }

    /// The reasoning effort requests carry: the operator's, where the model accepts that level
    /// ([`ModelProfile::supports_effort`]); `None` leaves the provider's default.
    pub fn reasoning_effort(&self) -> Option<ReasoningEffort> {
        self.settings
            .reasoning_effort
            .filter(|effort| self.profile.supports_effort(*effort))
    }
}

impl AssistantConfig {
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

        let api_key = var("API_KEY").unwrap_or_default();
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
        Some(Self::resolve(
            kind,
            api_key,
            model,
            base_url,
            ModelSettings {
                context_window,
                vision: var("VISION")
                    .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes")),
                reasoning_effort,
                facts: ModelFacts::default(),
            },
        ))
    }
}

/// A trimmed, non-empty env var.
fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}
