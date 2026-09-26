//! Provider registry: every static fact and quirk of each supported LLM vendor lives in one
//! declarative table (purser's proven pattern, adapted to env-driven server config).
//!
//! Architectural rule: **adding a provider touches this table and one arm of
//! [`crate::Transport::connect`]** (rig's per-provider clients are distinct concrete types).
//! Everything else reads these declarations through [`ProviderKind::profile`].

/// Supported providers — rig's native clients (Zai is Zhipu / Z.ai, the GLM models; the name
/// follows rig's). The lowercase id is the `{PREFIX}_PROVIDER` value (see [`crate::AssistantConfig::from_env`]);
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

/// How a model's facts can be asked of the provider itself (see [`crate::probe_model`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelProbe {
    /// The provider's API reports nothing beyond the model's id: the data layers answer alone.
    None,
    /// `GET {base}/v1/models/{id}` — limits, image input, thinking forms, effort levels.
    AnthropicModels,
    /// `POST {base}/api/show` on the daemon — trained context and capabilities.
    OllamaShow,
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
    /// The flagship anchor: the default model is the newest model of this id's family the
    /// catalog lists ([`ProviderKind::default_model`]), so the default follows releases; this id
    /// itself when the catalog knows no newer one (for Ollama, a commonly pulled local model).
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
    /// Every request must carry `max_tokens` (Anthropic refuses one without it).
    pub requires_max_tokens: bool,
    /// The output cap assumed for a model whose data states none — only consulted where a cap
    /// must be sent ([`Self::requires_max_tokens`]). Conservative: a model released since the
    /// data was refreshed is at worst held to it until the data catches up.
    pub fallback_max_output: Option<u32>,
    /// Some models of this provider inline their reasoning in the reply text as
    /// `<think>…</think>` instead of a separate channel (MiniMax M3; many Ollama chat
    /// templates): the engine splits it back out.
    pub inline_think: bool,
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
    /// How the provider reports a model's facts ([`crate::probe_model`]).
    pub model_probe: ModelProbe,
    /// The chat client's default endpoint (rig's per-provider default), so the models fetch
    /// composes on the same base a stored `base_url` override applies to.
    pub default_base_url: &'static str,
    /// How the live model list is fetched.
    pub models_endpoint: ModelsEndpoint,
    /// This provider's key in the models.dev catalog ([`crate::refresh_model_catalog`]) — the
    /// metadata source for the model picker and a resolution layer for windows, output caps,
    /// image input, reasoning, and prices. `None` for local providers (Ollama's models are the
    /// operator's own tags, probed live).
    pub catalog_id: Option<&'static str>,
}

const DEEPSEEK: ProviderProfile = ProviderProfile {
    id: "deepseek",
    label: "DeepSeek",
    default_model: "deepseek-v4-pro",
    requires_api_key: true,
    sends_temperature: true,
    needs_explicit_num_ctx: false,
    requires_max_tokens: false,
    fallback_max_output: None,
    inline_think: false,
    table_prefixes: &["", "deepseek/"],
    default_context_window: 131_072,
    window_override: WindowOverride::Cap,
    model_probe: ModelProbe::None,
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
    requires_max_tokens: false,
    fallback_max_output: None,
    inline_think: false,
    table_prefixes: &["", "openai/", "azure/"],
    default_context_window: 400_000,
    window_override: WindowOverride::Cap,
    model_probe: ModelProbe::None,
    default_base_url: "https://api.openai.com/v1",
    models_endpoint: ModelsEndpoint::OpenAiCompat,
    catalog_id: Some("openai"),
};

const ANTHROPIC: ProviderProfile = ProviderProfile {
    id: "anthropic",
    label: "Anthropic",
    default_model: "claude-fable-5-1",
    requires_api_key: true,
    // The current Claude models (Opus 4.7 onward, the Claude 5 family) reject an explicit
    // temperature with a 400; omit it where the catalog does not say otherwise.
    sends_temperature: false,
    needs_explicit_num_ctx: false,
    requires_max_tokens: true,
    fallback_max_output: Some(8_192),
    inline_think: false,
    table_prefixes: &["", "anthropic/"],
    default_context_window: 200_000,
    window_override: WindowOverride::Cap,
    model_probe: ModelProbe::AnthropicModels,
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
    requires_max_tokens: false,
    fallback_max_output: None,
    inline_think: true,
    table_prefixes: &["", "minimax/"],
    default_context_window: 200_000,
    window_override: WindowOverride::Cap,
    model_probe: ModelProbe::None,
    default_base_url: "https://api.minimax.io/v1",
    models_endpoint: ModelsEndpoint::OpenAiCompat,
    catalog_id: Some("minimax"),
};

const ZAI: ProviderProfile = ProviderProfile {
    id: "zai",
    label: "Z.ai",
    default_model: "glm-5.3",
    requires_api_key: true,
    sends_temperature: true,
    needs_explicit_num_ctx: false,
    requires_max_tokens: false,
    fallback_max_output: None,
    inline_think: false,
    table_prefixes: &["", "zai/", "zhipu/", "zhipuai/"],
    default_context_window: 200_000,
    window_override: WindowOverride::Cap,
    model_probe: ModelProbe::None,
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
    requires_max_tokens: false,
    fallback_max_output: None,
    inline_think: true,
    // LiteLLM's ollama entries are sparse and stale, so the table is only a weak fallback: the
    // settings page probes the daemon (/api/show) and stores the measured window explicitly
    // (Replace semantics). This low-ball only applies before any probe result is saved —
    // a too-small num_ctx truncates, a too-large one can exhaust the daemon's memory.
    table_prefixes: &["", "ollama/", "ollama_chat/"],
    default_context_window: 8_192,
    window_override: WindowOverride::Replace,
    model_probe: ModelProbe::OllamaShow,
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

    /// The model a configuration without one uses: the newest catalog model of the flagship
    /// anchor's family.
    pub fn default_model(self) -> String {
        crate::models::latest_of_family(self, self.profile().default_model)
    }

    /// The base URL this provider's APIs compose on: the operator's override (trimmed, without
    /// a trailing slash) or the provider's default — for Anthropic, normalized the way its chat
    /// client normalizes it (a stored `…/v1` or `…/v1/messages` addresses the same API).
    pub fn api_base(self, base_url: Option<&str>) -> String {
        let base = base_url
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .unwrap_or(self.profile().default_base_url)
            .trim_end_matches('/');
        match self {
            ProviderKind::Anthropic => {
                rig::providers::anthropic::client::normalize_anthropic_base_url(base)
            }
            _ => base.to_owned(),
        }
    }

    pub fn requires_api_key(self) -> bool {
        self.profile().requires_api_key
    }

    pub fn sends_temperature(self) -> bool {
        self.profile().sends_temperature
    }
}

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
    fn api_bases_compose_like_the_chat_clients() {
        assert_eq!(
            ProviderKind::Anthropic.api_base(None),
            "https://api.anthropic.com"
        );
        assert_eq!(
            ProviderKind::Anthropic.api_base(Some(" https://proxy.example/v1/ ")),
            "https://proxy.example"
        );
        assert_eq!(
            ProviderKind::Anthropic.api_base(Some("https://proxy.example/v1/messages")),
            "https://proxy.example"
        );
        assert_eq!(
            ProviderKind::Openai.api_base(Some("https://gateway.example/v1/")),
            "https://gateway.example/v1"
        );
        assert_eq!(
            ProviderKind::Ollama.api_base(Some("  ")),
            "http://localhost:11434"
        );
    }

    #[test]
    fn default_models_follow_the_catalog_within_the_flagship_family() {
        for kind in ProviderKind::ALL {
            let model = kind.default_model();
            assert!(!model.is_empty());
            if kind.profile().catalog_id.is_some() {
                assert!(
                    crate::catalog::catalog_lookup(kind, &model.to_ascii_lowercase()).is_some(),
                    "{} default {model} is not in the catalog",
                    kind.id()
                );
            }
        }
        assert_eq!(ProviderKind::Ollama.default_model(), "gpt-oss:20b");
    }

    #[test]
    fn provider_personalities_are_declared_not_patched() {
        assert!(!ProviderKind::Anthropic.sends_temperature());
        assert!(ProviderKind::Deepseek.sends_temperature());
        assert!(!ProviderKind::Ollama.requires_api_key());
        assert!(ProviderKind::Ollama.profile().needs_explicit_num_ctx);
        assert!(!ProviderKind::Deepseek.profile().needs_explicit_num_ctx);
        // Anthropic refuses a request without max_tokens, so it declares a fallback cap.
        let anthropic = ProviderKind::Anthropic.profile();
        assert!(anthropic.requires_max_tokens);
        assert!(anthropic.fallback_max_output.is_some());
        assert!(ProviderKind::Minimax.profile().inline_think);
        // Ollama's window is measured, not table-guessed: Replace semantics + local probing.
        let ollama = ProviderKind::Ollama.profile();
        assert_eq!(ollama.window_override, WindowOverride::Replace);
        assert_eq!(ollama.model_probe, ModelProbe::OllamaShow);
        assert_eq!(
            ProviderKind::Anthropic.profile().model_probe,
            ModelProbe::AnthropicModels
        );
        assert_eq!(
            ProviderKind::Deepseek.profile().window_override,
            WindowOverride::Cap
        );
    }
}
