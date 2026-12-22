//! The models users may choose among, each with the configuration a turn on it runs with.

use drawboy::{Missing, ModelConfig, ModelFacts, ModelSettings, ProviderKind};

use crate::store::{OfferedModel, ProviderConfig};

/// One model users may choose: the deployment's default — the active provider's configured
/// model — or one the operator offers beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModelChoice {
    /// `provider/model` (the provider's id, a slash, the model id): what a request names.
    pub id: String,
    /// What users see: the operator's label, or the model id.
    pub label: String,
    /// The provider's id.
    pub provider: String,
    /// What users see of the provider: it tells two that offer one model apart.
    pub provider_label: String,
    pub model: String,
    /// Whether the model accepts images.
    pub vision: bool,
    /// The model's context window (tokens).
    pub context_window: u32,
}

impl ModelChoice {
    fn new(label: String, config: &ModelConfig) -> Self {
        Self {
            id: choice_id(config.provider(), config.model()),
            label,
            provider: config.provider().to_owned(),
            provider_label: config.provider_label().to_owned(),
            model: config.model().to_owned(),
            vision: config.profile().supports_vision,
            context_window: config.profile().window,
        }
    }
}

/// A model's choice id: the provider's id, a slash, the model id. A provider's id holds no slash,
/// so the first one always separates the two (model ids may hold more).
pub(crate) fn choice_id(provider: &str, model: &str) -> String {
    format!("{provider}/{model}")
}

/// The models users may choose now: the default first when the operator did not list it, then the
/// offered ones in the operator's order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Catalog {
    choices: Vec<(ModelChoice, ModelConfig)>,
    /// The default's id; `None` exactly when the assistant is off (and `choices` is empty).
    default: Option<String>,
}

/// Why a request's model could not be chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Unchosen {
    /// The assistant is off.
    Off,
    /// The named model is not offered (any longer).
    NotOffered(String),
}

impl Catalog {
    /// The one model `config` names. None, or one that cannot run (logged), and the assistant is
    /// off.
    pub(crate) fn of(config: Option<ModelConfig>) -> Self {
        let Some(config) = config else {
            return Self::default();
        };
        if let Some(missing) =
            config
                .kind()
                .missing(config.api_key().expose(), config.base_url(), config.model())
        {
            tracing::warn!(
                provider = config.provider(),
                "the model's configuration has no {}; the assistant stays off",
                missing.noun()
            );
            return Self::default();
        }
        Self::managed(config, &[], &[])
    }

    /// `default` and the models `offered` beside it, each on its provider's configuration in
    /// `stored`. One whose provider cannot run is left out.
    pub(crate) fn managed(
        default: ModelConfig,
        offered: &[OfferedModel],
        stored: &[ProviderConfig],
    ) -> Self {
        let default_id = choice_id(default.provider(), default.model());
        let mut choices = Vec::new();
        for offer in offered {
            // The default keeps its own configuration wherever the operator lists it.
            let config = if choice_id(&offer.provider, &offer.model) == default_id {
                Some(default.clone())
            } else {
                stored
                    .iter()
                    .find(|provider| provider.id == offer.provider)
                    .and_then(|provider| offered_config(provider, offer))
                    .filter(|config| {
                        config
                            .kind()
                            .missing(config.api_key().expose(), config.base_url(), config.model())
                            .is_none()
                    })
            };
            choices.extend(
                config.map(|config| (ModelChoice::new(offer.label.clone(), &config), config)),
            );
        }
        if !choices.iter().any(|(choice, _)| choice.id == default_id) {
            let label = default.model().to_owned();
            choices.insert(0, (ModelChoice::new(label, &default), default));
        }
        Self {
            choices,
            default: Some(default_id),
        }
    }

    pub(crate) fn choices(&self) -> Vec<ModelChoice> {
        self.choices
            .iter()
            .map(|(choice, _)| choice.clone())
            .collect()
    }

    pub(crate) fn default_id(&self) -> Option<&str> {
        self.default.as_deref()
    }

    /// The configuration a request runs on: the model it names, or the default when it names
    /// none.
    pub(crate) fn choose(&self, requested: Option<&str>) -> Result<ModelConfig, Unchosen> {
        let default = self.default.as_deref().ok_or(Unchosen::Off)?;
        let id = requested.unwrap_or(default);
        self.choices
            .iter()
            .find(|(choice, _)| choice.id == id)
            .map(|(_, config)| config.clone())
            .ok_or_else(|| Unchosen::NotOffered(id.to_owned()))
    }

    /// The choice `id` names, when it is offered.
    pub(crate) fn find(&self, id: &str) -> Option<&ModelChoice> {
        self.choices
            .iter()
            .map(|(choice, _)| choice)
            .find(|choice| choice.id == id)
    }
}

/// What a stored provider speaks; `None` (logged) for a kind this build does not know.
pub(super) fn kind_of(provider: &ProviderConfig) -> Option<ProviderKind> {
    let kind = ProviderKind::from_id(&provider.kind);
    if kind.is_none() {
        tracing::warn!(provider = %provider.id, kind = %provider.kind, "a stored provider's kind is unknown to this build; it is left out");
    }
    kind
}

/// What people read for a provider: the operator's label, or its kind's.
pub(super) fn label_of(provider: &ProviderConfig, kind: ProviderKind) -> String {
    match provider.label.trim() {
        "" => kind.label().to_owned(),
        label => label.to_owned(),
    }
}

/// The model a stored provider runs: its own, or its kind's default.
pub(super) fn configured_model(kind: ProviderKind, provider: &ProviderConfig) -> String {
    match provider.model.trim() {
        "" => kind.default_model(),
        model => model.to_owned(),
    }
}

/// What a stored provider still lacks before it can run.
pub(super) fn missing(kind: ProviderKind, provider: &ProviderConfig) -> Option<Missing> {
    kind.missing(
        provider.api_key.expose(),
        Some(&provider.base_url),
        &configured_model(kind, provider),
    )
}

/// `model` on a stored provider's endpoint, key, and name, under `settings`; `None` (logged) for a
/// provider stored by an id that can be none.
fn config_on(
    kind: ProviderKind,
    provider: &ProviderConfig,
    model: String,
    settings: ModelSettings,
) -> Option<ModelConfig> {
    ModelConfig::new(kind, provider.api_key.clone(), model)
        .with_base_url(&provider.base_url)
        .with_settings(settings)
        .with_provider(&provider.id, label_of(provider, kind))
        .inspect_err(|problem| {
            tracing::warn!(provider = %provider.id, %problem, "a stored provider's id is wrong; it is left out");
        })
        .ok()
}

/// A stored provider's own model as it runs.
pub(super) fn configured(kind: ProviderKind, provider: &ProviderConfig) -> Option<ModelConfig> {
    let model = configured_model(kind, provider);
    config_on(kind, provider, model, provider.settings.clone())
}

/// An offered model as it runs: its provider's endpoint, key, and settings, with the model's own
/// reported facts — while they were measured at that endpoint (facts from another one describe
/// another deployment of the model: the model data stands in until a save measures it again).
/// The operator's image-input declaration names the configured model, so it carries over only to
/// that model.
pub(super) fn offered_config(
    provider: &ProviderConfig,
    offered: &OfferedModel,
) -> Option<ModelConfig> {
    let kind = kind_of(provider)?;
    let is_configured = configured_model(kind, provider) == offered.model;
    let facts = if same_endpoint(kind, &offered.measured_at, &provider.base_url) {
        offered.facts.clone()
    } else {
        ModelFacts::default()
    };
    let settings = ModelSettings {
        vision: is_configured && provider.settings.vision,
        facts,
        ..provider.settings.clone()
    };
    config_on(kind, provider, offered.model.clone(), settings)
}

/// Whether two stored base URLs address the same API.
pub(super) fn same_endpoint(kind: ProviderKind, a: &str, b: &str) -> bool {
    let normalize = |url: &str| kind.api_base(Some(url.trim()).filter(|url| !url.is_empty()));
    normalize(a) == normalize(b)
}
