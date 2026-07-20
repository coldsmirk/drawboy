//! Provider configuration: everything the assistant needs to reach its LLM vendor.
//!
//! Hosts usually assemble this from their own stored configuration (the drawboy-axum provider
//! suite does); [`AssistantConfig::from_env`] is the env bootstrap for fresh installs and small
//! hosts, reading `{PREFIX}_PROVIDER` / `_API_KEY` / `_MODEL` / `_BASE_URL` / `_CONTEXT_WINDOW`
//! / `_VISION` under a host-chosen prefix (heddle passes `HEDDLE_ASSISTANT`, the example host
//! `DRAWBOY`) — the "configured → enabled, unset → off" pattern.

use crate::model::{ResolvedModel, resolve_model};
use crate::provider::ProviderKind;

/// Everything the assistant needs to reach its LLM provider.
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
    /// Manual context window, interpreted per the provider's
    /// [`crate::provider::WindowOverride`]: a lower-only usage cap for data-resolved providers,
    /// the authoritative probed value for Ollama.
    pub context_window: Option<u32>,
    /// The operator's stored vision flag — the fallback where model data has no answer: models
    /// the data doesn't know, and Ollama (where the host stores the daemon probe's verdict
    /// here).
    pub declared_vision: bool,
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
            .field("context_window", &self.context_window)
            .field("declared_vision", &self.declared_vision)
            .finish()
    }
}

impl AssistantConfig {
    /// This configuration's model, resolved against the model-knowledge data
    /// ([`resolve_model`]).
    pub fn resolved_model(&self) -> ResolvedModel {
        resolve_model(
            self.kind,
            &self.model,
            self.context_window,
            self.declared_vision,
        )
    }

    /// The context window in effect — the denominator of the context gauge and the compaction
    /// thresholds.
    pub fn effective_context_window(&self) -> u32 {
        self.resolved_model().window
    }

    /// Whether the configured model accepts image input.
    pub fn supports_vision(&self) -> bool {
        self.resolved_model().supports_vision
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
        if api_key.is_empty() && kind.requires_api_key() {
            tracing::warn!(
                provider = kind.id(),
                "{prefix}_PROVIDER is set but {prefix}_API_KEY is missing; the assistant stays disabled"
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

        Some(Self {
            kind,
            api_key,
            model: var("MODEL").unwrap_or_else(|| kind.default_model().to_owned()),
            base_url: var("BASE_URL").map(|url| url.trim_end_matches('/').to_owned()),
            context_window,
            declared_vision: var("VISION")
                .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes")),
        })
    }
}

/// A trimmed, non-empty env var.
fn env_trimmed(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}
