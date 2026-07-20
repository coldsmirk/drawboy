//! Provider registry: every static fact and quirk of each supported LLM vendor lives in one
//! declarative table (purser's proven pattern, adapted to env-driven server config).
//!
//! Architectural rule: **adding a provider touches only this file** — one entry in the profile
//! table + one arm in [`with_provider_client!`] (rig's per-provider `Client`s are distinct
//! typestate concrete types that cannot be boxed into one; the macro is the only mandatory
//! second site). Everything else reads these declarations through [`ProviderKind::profile`].

/// Supported providers — rig 0.38's native clients (Zai is Zhipu / Z.ai, the GLM models;
/// the name follows rig's). The lowercase id is the `{PREFIX}_PROVIDER` value (see [`crate::AssistantConfig::from_env`]);
/// renaming one breaks configs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Deepseek,
    Openai,
    Anthropic,
    Minimax,
    Zai,
    Ollama,
}

/// Semantics of the stored manual window relative to the window resolved from model data
/// ([`crate::resolve_model`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowOverride {
    /// Lower-only (cost control): a manual value above the resolved one is ignored; the window
    /// ceiling always follows the model data.
    Cap,
    /// Full replacement: the window follows the local measurement (probed by the settings page
    /// and stored explicitly), allowed to exceed the table/default guess.
    Replace,
}

/// How this provider's live model list is fetched (see [`crate::list_chat_models`]). The list is
/// the settings page's model picker — always the provider's own catalog, never a hardcoded one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelsEndpoint {
    /// `GET {base}/models` with `Authorization: Bearer` — the OpenAI-compatible convention
    /// (OpenAI and DeepSeek/MiniMax document it; Z.ai is compatible-by-convention and degrades
    /// gracefully when the route is absent).
    OpenAiCompat,
    /// `GET {base}/v1/models` with `x-api-key` + `anthropic-version` headers, `after_id`
    /// pagination (rig's Anthropic base URL carries no `/v1`).
    Anthropic,
    /// The local daemon's `/api/tags` (see [`crate::list_ollama_models`]).
    LocalTags,
}

/// Every static fact about one provider. The fields are the docs: read a profile and you know
/// this provider's personality.
#[derive(Debug)]
pub struct ProviderProfile {
    /// The `{PREFIX}_PROVIDER` value (see [`crate::AssistantConfig::from_env`]) and the status API's `provider` field.
    pub id: &'static str,
    pub label: &'static str,
    /// Default model when none is configured (each provider's current flagship;
    /// for Ollama, a commonly pulled local model).
    pub default_model: &'static str,
    /// Whether an API key is mandatory (false for the local Ollama daemon — rig still accepts an
    /// empty key there, so a client can always be assembled).
    pub requires_api_key: bool,
    /// Whether the provider accepts an explicit `temperature`. Reasoning models reject it
    /// outright (a rejected value fails the whole request, whereas omitting it just applies the
    /// upstream default) — e.g. Anthropic's claude-opus-4-x line.
    pub sends_temperature: bool,
    /// Request body must carry `num_ctx` explicitly (Ollama: omitting it silently truncates the
    /// context to the daemon's small default window).
    pub needs_explicit_num_ctx: bool,
    /// Candidate key prefixes for this provider's models in the embedded LiteLLM table
    /// (including the bare name — see [`crate::resolve_model`]).
    pub table_prefixes: &'static [&'static str],
    /// Conservative context window (tokens) assumed when the model data resolves nothing — the
    /// denominator of the console's context gauge and the compaction thresholds. Deliberately
    /// low-balled per vendor: compacting a little early is harmless, overflowing a request is
    /// not.
    pub default_context_window: u32,
    /// What the settings page's stored window means for this provider.
    pub window_override: WindowOverride,
    /// Model list and window/vision capabilities can be measured from a local instance
    /// (Ollama's `/api/tags`, `/api/show` — see [`crate::probe_ollama_model`]).
    pub probes_local_instance: bool,
    /// The chat client's default endpoint (rig's per-provider default), so the models fetch
    /// composes on the same base a stored `base_url` override applies to.
    pub default_base_url: &'static str,
    /// How the live model list is fetched.
    pub models_endpoint: ModelsEndpoint,
    /// This provider's key in the models.dev catalog ([`crate::catalog`]) — the metadata source
    /// for the model picker and the first resolution layer for context windows and image input.
    /// `None` for local providers (Ollama's models are the operator's own tags, probed live).
    pub catalog_id: Option<&'static str>,
}

const DEEPSEEK: ProviderProfile = ProviderProfile {
    id: "deepseek",
    label: "DeepSeek",
    default_model: "deepseek-v4-pro",
    requires_api_key: true,
    sends_temperature: true,
    needs_explicit_num_ctx: false,
    table_prefixes: &["", "deepseek/"],
    default_context_window: 131_072,
    window_override: WindowOverride::Cap,
    probes_local_instance: false,
    default_base_url: "https://api.deepseek.com",
    models_endpoint: ModelsEndpoint::OpenAiCompat,
    catalog_id: Some("deepseek"),
};

const OPENAI: ProviderProfile = ProviderProfile {
    id: "openai",
    label: "OpenAI",
    default_model: "gpt-5.6",
    requires_api_key: true,
    sends_temperature: true,
    needs_explicit_num_ctx: false,
    table_prefixes: &["", "openai/", "azure/"],
    default_context_window: 400_000,
    window_override: WindowOverride::Cap,
    probes_local_instance: false,
    default_base_url: "https://api.openai.com/v1",
    models_endpoint: ModelsEndpoint::OpenAiCompat,
    catalog_id: Some("openai"),
};

const ANTHROPIC: ProviderProfile = ProviderProfile {
    id: "anthropic",
    label: "Anthropic",
    default_model: "claude-opus-4-8",
    requires_api_key: true,
    // The Claude reasoning models (Opus 4.7/4.8, Fable 5 — the default here is claude-opus-4-8)
    // reject an explicit temperature with a 400; omit it and use the model's default.
    sends_temperature: false,
    needs_explicit_num_ctx: false,
    table_prefixes: &["", "anthropic/"],
    default_context_window: 200_000,
    window_override: WindowOverride::Cap,
    probes_local_instance: false,
    default_base_url: "https://api.anthropic.com",
    models_endpoint: ModelsEndpoint::Anthropic,
    catalog_id: Some("anthropic"),
};

const MINIMAX: ProviderProfile = ProviderProfile {
    id: "minimax",
    label: "MiniMax",
    default_model: "MiniMax-M3",
    requires_api_key: true,
    sends_temperature: true,
    needs_explicit_num_ctx: false,
    table_prefixes: &["", "minimax/"],
    default_context_window: 200_000,
    window_override: WindowOverride::Cap,
    probes_local_instance: false,
    default_base_url: "https://api.minimax.io/v1",
    models_endpoint: ModelsEndpoint::OpenAiCompat,
    catalog_id: Some("minimax"),
};

const ZAI: ProviderProfile = ProviderProfile {
    id: "zai",
    label: "Z.ai",
    default_model: "glm-5.2",
    requires_api_key: true,
    sends_temperature: true,
    needs_explicit_num_ctx: false,
    table_prefixes: &["", "zai/", "zhipu/", "zhipuai/"],
    default_context_window: 200_000,
    window_override: WindowOverride::Cap,
    probes_local_instance: false,
    default_base_url: "https://api.z.ai/api/paas/v4",
    models_endpoint: ModelsEndpoint::OpenAiCompat,
    catalog_id: Some("zai"),
};

const OLLAMA: ProviderProfile = ProviderProfile {
    id: "ollama",
    label: "Ollama",
    default_model: "gpt-oss:20b",
    requires_api_key: false,
    sends_temperature: true,
    needs_explicit_num_ctx: true,
    // LiteLLM's ollama entries are sparse and stale, so the table is only a weak fallback: the
    // settings page probes the daemon (/api/show) and stores the measured window explicitly
    // (Replace semantics). This low-ball only applies before any probe result is saved —
    // a too-small num_ctx truncates, a too-large one can exhaust the daemon's memory.
    table_prefixes: &["", "ollama/", "ollama_chat/"],
    default_context_window: 8_192,
    window_override: WindowOverride::Replace,
    probes_local_instance: true,
    default_base_url: "http://localhost:11434",
    models_endpoint: ModelsEndpoint::LocalTags,
    catalog_id: None,
};

impl ProviderKind {
    pub const ALL: [ProviderKind; 6] = [
        ProviderKind::Deepseek,
        ProviderKind::Openai,
        ProviderKind::Anthropic,
        ProviderKind::Minimax,
        ProviderKind::Zai,
        ProviderKind::Ollama,
    ];

    pub const fn profile(self) -> &'static ProviderProfile {
        match self {
            ProviderKind::Deepseek => &DEEPSEEK,
            ProviderKind::Openai => &OPENAI,
            ProviderKind::Anthropic => &ANTHROPIC,
            ProviderKind::Minimax => &MINIMAX,
            ProviderKind::Zai => &ZAI,
            ProviderKind::Ollama => &OLLAMA,
        }
    }

    /// Parse a `{PREFIX}_PROVIDER` value (see [`crate::AssistantConfig::from_env`]) (case-insensitive).
    pub fn from_id(id: &str) -> Option<Self> {
        let id = id.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    pub fn id(self) -> &'static str {
        self.profile().id
    }

    pub fn label(self) -> &'static str {
        self.profile().label
    }

    pub fn default_model(self) -> &'static str {
        self.profile().default_model
    }

    pub fn requires_api_key(self) -> bool {
        self.profile().requires_api_key
    }

    pub fn sends_temperature(self) -> bool {
        self.profile().sends_temperature
    }

    /// Extra request-body params some providers need (rig `additional_params`; currently only
    /// Ollama's `num_ctx`). Takes the *effective* window — omitting `num_ctx` would silently
    /// truncate the context to the daemon's small default.
    pub fn extra_request_params(&self, context_window: u32) -> Option<serde_json::Value> {
        self.profile()
            .needs_explicit_num_ctx
            .then(|| serde_json::json!({ "num_ctx": context_window }))
    }

    /// The request-body params that turn a reasoning model's thinking *on and up*, for a model
    /// whose highest settable effort is `effort_max` (from the models.dev catalog; `None` for a
    /// reasoning model with no effort levels). `None` when this provider surfaces reasoning
    /// without a request param.
    ///
    /// Only **OpenAI** (Responses API) takes a settable effort here: `reasoning.effort` at the
    /// model's own ceiling, plus `reasoning.summary` so the thinking is actually returned. The
    /// effort is clamped to `xhigh` — rig 0.38's `ReasoningEffort` enum stops there (a raw `max`
    /// fails its typed `additional_params` deserialize), so `xhigh` is the highest drawboy can
    /// currently express even for models (gpt-5.6) that accept `max`. The other providers either
    /// reason automatically (DeepSeek/MiniMax — surfaced already) or gate thinking behind
    /// version-specific params outside this effort model (Anthropic/Ollama), so they stay `None`.
    pub fn reasoning_request_params(&self, effort_max: Option<&str>) -> Option<serde_json::Value> {
        match self {
            ProviderKind::Openai => {
                let mut reasoning = serde_json::Map::new();
                // Highest effort rig can express for this model: min(model ceiling, xhigh).
                if let Some(level) = effort_max
                    && crate::catalog::effort_rank(level) > 0
                {
                    let expressible = if crate::catalog::effort_rank(level)
                        >= crate::catalog::effort_rank("xhigh")
                    {
                        "xhigh"
                    } else {
                        level
                    };
                    reasoning.insert("effort".into(), expressible.into());
                }
                // Ask for the reasoning summary — without it the Responses API returns no
                // thinking at all, only the final answer.
                reasoning.insert("summary".into(), "auto".into());
                Some(serde_json::json!({ "reasoning": reasoning }))
            }
            _ => None,
        }
    }
}

/// Dispatch to the concrete rig `Client` type per provider: `$client` is bound as a **type
/// alias** for it inside `$body` (purser's proven shape). rig's per-provider clients are
/// distinct typestate concrete types that can't be boxed into one — this macro is the only
/// second site (besides the profile table) a new provider must touch.
macro_rules! with_provider_client {
    ($kind:expr, $client:ident => $body:block) => {{
        use rig::providers::{anthropic, deepseek, minimax, ollama, openai, zai};
        match $kind {
            $crate::provider::ProviderKind::Deepseek => {
                type $client = deepseek::Client;
                $body
            }
            $crate::provider::ProviderKind::Openai => {
                type $client = openai::Client;
                $body
            }
            $crate::provider::ProviderKind::Anthropic => {
                type $client = anthropic::Client;
                $body
            }
            $crate::provider::ProviderKind::Minimax => {
                type $client = minimax::Client;
                $body
            }
            $crate::provider::ProviderKind::Zai => {
                type $client = zai::Client;
                $body
            }
            $crate::provider::ProviderKind::Ollama => {
                type $client = ollama::Client;
                $body
            }
        }
    }};
}
pub(crate) use with_provider_client;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_consistent_and_ids_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for kind in ProviderKind::ALL {
            let profile = kind.profile();
            assert!(seen.insert(profile.id), "duplicate id: {}", profile.id);
            assert_eq!(ProviderKind::from_id(profile.id), Some(kind));
            assert_eq!(
                ProviderKind::from_id(&profile.id.to_uppercase()),
                Some(kind)
            );
            assert!(!profile.default_model.is_empty());
            // The bare-name prefix must be present, else a raw table key typed as the model
            // would never match.
            assert!(
                profile.table_prefixes.contains(&""),
                "{} missing bare-name prefix",
                profile.id
            );
            assert!(profile.default_context_window > 0);
        }
        assert_eq!(ProviderKind::from_id("no-such-provider"), None);
    }

    #[test]
    fn provider_personalities_are_declared_not_patched() {
        assert!(!ProviderKind::Anthropic.sends_temperature());
        assert!(ProviderKind::Deepseek.sends_temperature());
        assert!(!ProviderKind::Ollama.requires_api_key());
        assert!(ProviderKind::Ollama.extra_request_params(32_768).is_some());
        assert!(
            ProviderKind::Deepseek
                .extra_request_params(32_768)
                .is_none()
        );
        // Ollama's window is measured, not table-guessed: Replace semantics + local probing.
        let ollama = ProviderKind::Ollama.profile();
        assert_eq!(ollama.window_override, WindowOverride::Replace);
        assert!(ollama.probes_local_instance);
        assert_eq!(
            ProviderKind::Deepseek.profile().window_override,
            WindowOverride::Cap
        );
    }

    #[test]
    fn openai_reasoning_params_request_summary_and_clamp_effort_to_xhigh() {
        // A model whose ceiling is `max` (gpt-5.6) is capped at rig's `xhigh`; the summary is
        // always requested so the thinking is actually returned.
        let params = ProviderKind::Openai
            .reasoning_request_params(Some("max"))
            .expect("openai reasons");
        assert_eq!(params["reasoning"]["effort"], "xhigh");
        assert_eq!(params["reasoning"]["summary"], "auto");

        // A lower ceiling passes through unclamped.
        let high = ProviderKind::Openai
            .reasoning_request_params(Some("high"))
            .unwrap();
        assert_eq!(high["reasoning"]["effort"], "high");

        // No effort levels → summary only (no effort key).
        let summary_only = ProviderKind::Openai.reasoning_request_params(None).unwrap();
        assert!(summary_only["reasoning"].get("effort").is_none());
        assert_eq!(summary_only["reasoning"]["summary"], "auto");
    }

    #[test]
    fn non_openai_providers_take_no_reasoning_request_param() {
        // DeepSeek/MiniMax reason automatically (surfaced already); Anthropic/Ollama gate
        // thinking outside this effort model — none carry a request param here.
        for kind in [
            ProviderKind::Deepseek,
            ProviderKind::Anthropic,
            ProviderKind::Minimax,
            ProviderKind::Zai,
            ProviderKind::Ollama,
        ] {
            assert!(kind.reasoning_request_params(Some("max")).is_none());
        }
    }
}
