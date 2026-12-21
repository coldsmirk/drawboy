//! Provider configuration: several providers side by side, one active, resolved from the store
//! at every use — configuration is runtime state, so replicas never disagree and a save needs no
//! propagation.
//!
//! The active provider's configured model is the deployment's default; the operator may offer
//! users more models beside it, each riding a configured provider. Users choose among those
//! ([`ModelChoice`]) and nothing else: a model nobody offered is never reachable from a request.
//!
//! A stored API key stays bound to the endpoint it was saved with: a draft that points somewhere
//! else — a connection test, a model listing, or a save — must bring its own key, so a settings
//! call can never carry the stored secret to an address of its choosing; and a save keeps the
//! stored key only while the store still holds it for that endpoint, so a concurrent save moving
//! the provider cannot hand it over either. Model facts are likewise bound to the endpoint they
//! were measured at: an offered model's facts from another endpoint are not used.

use std::sync::Arc;
use std::time::Instant;

use drawboy::{
    AssistantConfig, ManagementError, Missing, ModelFacts, ModelListing, ModelOption, ModelProbe,
    ModelProfile, ModelSettings, ModelsEndpoint, ProviderKind, ReasoningEffort, SharedHttpClient,
    Transport, list_chat_models, list_ollama_models, probe_model, refresh_model_catalog,
    resolve_model,
};

use crate::store::{
    Adoption, AssistantState, KeyUpdate, MeasuredModel, OfferedModel, ProviderRecord,
    ProviderStore, ProviderUpdate, PutOutcome, StoreError,
};

/// One provider this build speaks, as a settings form renders it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderInfo {
    pub kind: ProviderKind,
    /// The model a configuration without one uses.
    pub default_model: String,
    /// Models are listed from the operator's own server, not a cloud catalog.
    pub local: bool,
    /// The provider reports model facts when a configuration is saved.
    pub probes: bool,
}

/// One stored configuration, the key redacted.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderView {
    pub kind: ProviderKind,
    pub model: String,
    pub base_url: String,
    pub settings: ModelSettings,
    pub has_api_key: bool,
    /// What the configuration still lacks before it can run; `None` when it can.
    pub missing: Option<Missing>,
    /// What the configuration resolves to now.
    pub profile: ModelProfile,
}

/// One offered model, the way a settings form reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct OfferedView {
    /// Its choice id ([`ModelChoice::id`]).
    pub id: String,
    pub kind: ProviderKind,
    pub model: String,
    pub label: String,
    /// What the model resolves to on its provider's configuration.
    pub profile: ModelProfile,
}

/// The whole configuration: what the build speaks, the switch, the active provider, every
/// stored configuration, and the models offered to users.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderOverview {
    pub providers: Vec<ProviderInfo>,
    pub enabled: bool,
    pub active: Option<ProviderKind>,
    pub configs: Vec<ProviderView>,
    /// In the operator's order.
    pub offered: Vec<OfferedView>,
}

/// One model users may choose: the deployment's default — the active provider's configured
/// model — or one the operator offers beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelChoice {
    /// `provider/model` (the provider id, a slash, the model id): what a request names.
    pub id: String,
    /// What users see: the operator's label, or the model id.
    pub label: String,
    pub kind: ProviderKind,
    pub model: String,
    /// Whether the model accepts images.
    pub vision: bool,
    /// The model's context window (tokens).
    pub context_window: u32,
}

/// One entry of the models offered to users, as a settings form holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferDraft {
    pub kind: ProviderKind,
    pub model: String,
    /// Empty: the model id.
    pub label: String,
}

/// A configuration a settings form holds (possibly unsaved).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderDraft {
    pub kind: ProviderKind,
    /// `None`: the stored key (for the stored endpoint only); `Some("")`: no key.
    pub api_key: Option<String>,
    /// Empty: the provider's default model.
    pub model: String,
    /// Empty: the provider's default endpoint.
    pub base_url: String,
    pub context_window: Option<u32>,
    pub vision: bool,
    pub reasoning_effort: Option<ReasoningEffort>,
}

impl ProviderDraft {
    fn model(&self) -> String {
        match self.model.trim() {
            "" => self.kind.default_model(),
            model => model.to_owned(),
        }
    }

    fn base_url(&self) -> Option<&str> {
        Some(self.base_url.trim()).filter(|url| !url.is_empty())
    }
}

/// A save's result: the refreshed overview, and why the model's facts could not be measured
/// (the save stands either way; resolution falls back to the model data).
#[derive(Clone, Debug, PartialEq)]
pub struct SavedProvider {
    pub overview: ProviderOverview,
    pub probe_error: Option<String>,
}

/// A connection test's verdict — reachability and credential problems are results, not errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionTest {
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

/// A draft's model, resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedModel {
    /// The model the draft names (the provider's default when it names none).
    pub model: String,
    pub profile: ModelProfile,
}

/// Why a configuration change was refused.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    /// The change itself is wrong; the message is display-ready.
    #[error("{0}")]
    Invalid(String),
    /// The configuration changed while the change was in flight (another operator's save);
    /// nothing was written.
    #[error(
        "the provider's configuration changed while it was being saved; review it and save again"
    )]
    Conflict,
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Provider configuration.
#[derive(Clone)]
pub struct ProviderService {
    store: Arc<dyn ProviderStore>,
    /// The environment's configuration, adopted into the store while nothing was ever saved.
    env: Option<AssistantConfig>,
    http: SharedHttpClient,
}

impl ProviderService {
    pub(crate) fn new(
        store: Arc<dyn ProviderStore>,
        env: Option<AssistantConfig>,
        http: SharedHttpClient,
    ) -> Self {
        Self { store, env, http }
    }

    /// The models users may choose right now, each resolved to the configuration a turn runs
    /// on. Empty when the assistant is switched off, no provider is active, or the active one
    /// is unusable (logged — an active provider that silently does nothing is the failure to
    /// avoid): the assistant is on exactly when it has a default.
    pub(crate) async fn catalog(&self) -> Result<Catalog, StoreError> {
        let Some(state) = self.state().await? else {
            return Ok(Catalog::default());
        };
        if !state.enabled {
            return Ok(Catalog::default());
        }
        let Some(active) = state.active_provider else {
            return Ok(Catalog::default());
        };
        let records = self.store.list().await?;
        let Some(record) = records.iter().find(|record| record.provider == active) else {
            tracing::warn!(provider = %active, "the active provider has no stored configuration; the assistant stays off");
            return Ok(Catalog::default());
        };
        let Some(default) = usable_config(record) else {
            return Ok(Catalog::default());
        };
        let default_id = choice_id(default.kind.id(), &default.model);
        let mut choices = Vec::new();
        for offered in self.store.offered().await? {
            let Some(kind) = ProviderKind::from_id(&offered.provider) else {
                continue;
            };
            let id = choice_id(kind.id(), &offered.model);
            // The default keeps its own configuration wherever the operator lists it.
            let config = if id == default_id {
                default.clone()
            } else {
                let Some(record) = records
                    .iter()
                    .find(|record| record.provider == offered.provider)
                    .filter(|record| {
                        kind.missing(&record.api_key, Some(&record.base_url), &offered.model)
                            .is_none()
                    })
                else {
                    continue;
                };
                offered_config(kind, record, &offered)
            };
            choices.push((choice(id, offered.label, &config), config));
        }
        if !choices.iter().any(|(choice, _)| choice.id == default_id) {
            let label = default.model.clone();
            choices.insert(0, (choice(default_id.clone(), label, &default), default));
        }
        Ok(Catalog {
            choices,
            default: Some(default_id),
        })
    }

    /// Replace the models offered to users beside the default, measuring each one's facts at
    /// its provider — with that provider's stored key, at its stored endpoint. Every entry names
    /// a configured provider that can be used, once; an empty label is the model id.
    pub async fn offer(&self, drafts: Vec<OfferDraft>) -> Result<SavedProvider, ProviderError> {
        self.state().await?;
        let records = self.store.list().await?;
        let mut offered: Vec<OfferedModel> = Vec::with_capacity(drafts.len());
        let mut probe_errors = Vec::new();
        for draft in drafts {
            let kind = draft.kind;
            let model = draft.model.trim().to_owned();
            if model.is_empty() {
                return Err(ProviderError::Invalid(
                    "every offered model needs a model id".to_owned(),
                ));
            }
            let record = records
                .iter()
                .find(|record| record.provider == kind.id())
                .ok_or_else(|| {
                    ProviderError::Invalid(format!("provider '{}' is not configured", kind.id()))
                })?;
            if let Some(missing) = kind.missing(&record.api_key, Some(&record.base_url), &model) {
                return Err(ProviderError::Invalid(format!(
                    "provider '{}' has no {} configured",
                    kind.id(),
                    missing.noun()
                )));
            }
            let id = choice_id(kind.id(), &model);
            if offered
                .iter()
                .any(|entry| choice_id(&entry.provider, &entry.model) == id)
            {
                return Err(ProviderError::Invalid(format!("'{id}' is offered twice")));
            }
            let base_url = Some(record.base_url.trim()).filter(|url| !url.is_empty());
            let facts = match probe_model(&self.http, kind, base_url, record.api_key.trim(), &model)
                .await
            {
                Ok(facts) => facts,
                Err(error) => {
                    tracing::warn!(model = %id, %error, "the model probe failed; offering it without facts");
                    probe_errors.push(format!("{id}: {error}"));
                    ModelFacts::default()
                }
            };
            let label = match draft.label.trim() {
                "" => model.clone(),
                label => label.to_owned(),
            };
            offered.push(OfferedModel {
                provider: record.provider.clone(),
                model,
                label,
                facts,
                measured_at: record.base_url.clone(),
            });
        }
        self.store.set_offered(&offered).await?;
        Ok(SavedProvider {
            overview: self.overview().await?,
            probe_error: (!probe_errors.is_empty()).then(|| probe_errors.join("; ")),
        })
    }

    /// The whole configuration.
    pub async fn overview(&self) -> Result<ProviderOverview, StoreError> {
        let state = self.state().await?;
        let records = self.store.list().await?;
        let offered = self.store.offered().await?;
        Ok(ProviderOverview {
            providers: ProviderKind::ALL
                .into_iter()
                .map(|kind| ProviderInfo {
                    kind,
                    default_model: kind.default_model(),
                    local: kind.profile().models_endpoint == ModelsEndpoint::LocalTags
                        || kind.profile().requires_endpoint,
                    probes: kind.profile().model_probe != ModelProbe::None,
                })
                .collect(),
            enabled: state.as_ref().is_some_and(|state| state.enabled),
            active: state
                .and_then(|state| state.active_provider)
                .and_then(|id| ProviderKind::from_id(&id)),
            configs: records.iter().filter_map(view).collect(),
            offered: offered
                .iter()
                .filter_map(|entry| {
                    let kind = ProviderKind::from_id(&entry.provider)?;
                    let record = records
                        .iter()
                        .find(|record| record.provider == entry.provider)?;
                    Some(OfferedView {
                        id: choice_id(kind.id(), &entry.model),
                        kind,
                        model: entry.model.clone(),
                        label: entry.label.clone(),
                        profile: offered_config(kind, record, entry).profile,
                    })
                })
                .collect(),
        })
    }

    /// Save one provider's configuration, measuring the model's facts with the key it will use —
    /// and, when the save moves the provider to another endpoint, the facts of the models offered
    /// on it. A save is a draft: no key is required until the provider becomes active.
    pub async fn save(&self, draft: ProviderDraft) -> Result<SavedProvider, ProviderError> {
        self.state().await?;
        if draft.context_window == Some(0) {
            return Err(ProviderError::Invalid(
                "context_window must be a positive number of tokens".to_owned(),
            ));
        }
        let kind = draft.kind;
        let stored = self.store.get(kind.id()).await?;
        let (api_key, key) = match draft.api_key.as_deref().map(str::trim) {
            Some("") => (KeyUpdate::Clear, String::new()),
            Some(key) => (KeyUpdate::Set(key.to_owned()), key.to_owned()),
            None => match &stored {
                Some(stored) if !stored.api_key.is_empty() => {
                    if !same_endpoint(kind, &stored.base_url, &draft.base_url) {
                        return Err(ProviderError::Invalid(
                            "the stored API key stays bound to its endpoint; enter the key again to use a different one"
                                .to_owned(),
                        ));
                    }
                    (
                        KeyUpdate::Keep {
                            base_url: stored.base_url.clone(),
                        },
                        stored.api_key.clone(),
                    )
                }
                // No key is stored: there is nothing to keep.
                _ => (KeyUpdate::Clear, String::new()),
            },
        };
        let model = draft.model();
        let mut probe_errors = Vec::new();
        let facts = match probe_model(&self.http, kind, draft.base_url(), &key, &model).await {
            Ok(facts) => facts,
            Err(error) => {
                tracing::warn!(provider = kind.id(), %error, "the model probe failed; saving without facts");
                probe_errors.push(error.to_string());
                ModelFacts::default()
            }
        };
        // Facts measured at the old endpoint describe another deployment of the offered models:
        // a save that moves the provider measures them again where they will run.
        let mut offered = Vec::new();
        let moved = stored
            .as_ref()
            .is_some_and(|stored| !same_endpoint(kind, &stored.base_url, &draft.base_url));
        if moved {
            for entry in self.store.offered().await? {
                if entry.provider != kind.id() || entry.model == model {
                    continue;
                }
                let facts = match probe_model(
                    &self.http,
                    kind,
                    draft.base_url(),
                    &key,
                    &entry.model,
                )
                .await
                {
                    Ok(facts) => facts,
                    Err(error) => {
                        let id = choice_id(kind.id(), &entry.model);
                        tracing::warn!(model = %id, %error, "the model probe failed; offering it without facts");
                        probe_errors.push(format!("{id}: {error}"));
                        ModelFacts::default()
                    }
                };
                offered.push(MeasuredModel {
                    model: entry.model,
                    facts,
                });
            }
        }
        let update = ProviderUpdate {
            api_key,
            model: draft.model.trim().to_owned(),
            base_url: draft.base_url.trim().trim_end_matches('/').to_owned(),
            settings: ModelSettings {
                context_window: draft.context_window,
                vision: draft.vision,
                reasoning_effort: draft.reasoning_effort,
                facts,
            },
            offered,
        };
        match self.store.put(kind.id(), &update).await? {
            PutOutcome::Saved(_) => {}
            PutOutcome::Moved => return Err(ProviderError::Conflict),
        }
        Ok(SavedProvider {
            overview: self.overview().await?,
            probe_error: (!probe_errors.is_empty()).then(|| probe_errors.join("; ")),
        })
    }

    /// Switch the assistant on or off and choose the active provider. The active provider must
    /// be configured and usable, so a switch never leaves the next turn with nothing to talk to.
    pub async fn set_state(
        &self,
        enabled: Option<bool>,
        active: Option<ProviderKind>,
    ) -> Result<ProviderOverview, ProviderError> {
        let mut state = self.state().await?.unwrap_or(AssistantState {
            enabled: false,
            active_provider: None,
        });
        if let Some(kind) = active {
            let record = self.store.get(kind.id()).await?.ok_or_else(|| {
                ProviderError::Invalid(format!("provider '{}' is not configured", kind.id()))
            })?;
            if let Some(missing) = missing(kind, &record) {
                return Err(ProviderError::Invalid(format!(
                    "provider '{}' has no {} configured",
                    kind.id(),
                    missing.noun()
                )));
            }
            state.active_provider = Some(kind.id().to_owned());
        }
        if let Some(enabled) = enabled {
            state.enabled = enabled;
        }
        self.store.set_state(&state).await?;
        Ok(self.overview().await?)
    }

    /// Delete a provider's configuration (the active pointer clears with it).
    pub async fn delete(&self, kind: ProviderKind) -> Result<ProviderOverview, StoreError> {
        self.state().await?;
        self.store.delete(kind.id()).await?;
        self.overview().await
    }

    /// One minimal completion against the draft, end to end.
    pub async fn test(&self, draft: &ProviderDraft) -> Result<ConnectionTest, StoreError> {
        let key = self.draft_key(draft).await?;
        if let Some(missing) = draft.kind.missing(&key, draft.base_url(), &draft.model()) {
            return Ok(ConnectionTest {
                ok: false,
                latency_ms: None,
                error: Some(format!(
                    "provider '{}' needs {} for this endpoint",
                    draft.kind.id(),
                    match missing {
                        Missing::ApiKey => "an API key",
                        Missing::Endpoint => "an endpoint",
                        Missing::Model => "a model",
                    }
                )),
            });
        }
        let config = draft_config(draft, key);
        let failed = |error: String| ConnectionTest {
            ok: false,
            latency_ms: None,
            error: Some(error),
        };
        let transport = Transport::connect(&config, &self.http);
        let started = Instant::now();
        Ok(match transport.test_connection().await {
            Ok(()) => ConnectionTest {
                ok: true,
                latency_ms: Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)),
                error: None,
            },
            Err(failure) => failed(format!("{} ({})", failure.detail, failure.class.code())),
        })
    }

    /// Resolve the draft's model: the provider's own report where it gives one, the model data
    /// otherwise. The operator's window is left out — a settings form needs the model's own
    /// ceiling.
    pub async fn resolve(&self, draft: &ProviderDraft) -> Result<ResolvedModel, StoreError> {
        refresh_model_catalog(&self.http).await;
        let key = self.draft_key(draft).await?;
        let model = draft.model();
        let facts = probe_model(&self.http, draft.kind, draft.base_url(), &key, &model)
            .await
            .unwrap_or_default();
        let settings = ModelSettings {
            vision: draft.vision,
            facts,
            ..ModelSettings::default()
        };
        Ok(ResolvedModel {
            profile: resolve_model(draft.kind, &model, &settings),
            model,
        })
    }

    /// The models the draft could use: the local instance's tags (Ollama), or the provider's own
    /// listing with a key, curated — the models.dev catalog without one.
    pub async fn models(&self, draft: &ProviderDraft) -> Result<ModelListing, ManagementError> {
        let key = self
            .draft_key(draft)
            .await
            .map_err(|error| ManagementError::Unreachable(error.to_string()))?;
        if draft.kind.profile().models_endpoint == ModelsEndpoint::LocalTags {
            let ids = list_ollama_models(&self.http, draft.base_url(), &key).await?;
            return Ok(ModelListing {
                models: ids
                    .into_iter()
                    .map(|id| ModelOption {
                        id,
                        name: None,
                        context: None,
                        release_date: None,
                    })
                    .collect(),
                source: "provider",
            });
        }
        refresh_model_catalog(&self.http).await;
        list_chat_models(&self.http, draft.kind, draft.base_url(), &key).await
    }

    /// The stored state — adopting the environment's configuration first while nothing was ever
    /// saved. Every operation starts here, so no save precedes the adoption; and the adoption is
    /// one atomic step that loses to any state stored meanwhile, so a slow replica's adoption
    /// never overwrites what an operator did after a faster one's. Nor does it replace a
    /// configuration already stored for its provider.
    async fn state(&self) -> Result<Option<AssistantState>, StoreError> {
        if let Some(state) = self.store.state().await? {
            return Ok(Some(state));
        }
        let Some(env) = &self.env else {
            return Ok(None);
        };
        // Measured only for a configuration the adoption would store.
        let facts = if self.store.get(env.kind.id()).await?.is_none() {
            probe_model(
                &self.http,
                env.kind,
                env.base_url.as_deref(),
                &env.api_key,
                &env.model,
            )
            .await
            .unwrap_or_default()
        } else {
            ModelFacts::default()
        };
        let state = AssistantState {
            enabled: true,
            active_provider: Some(env.kind.id().to_owned()),
        };
        let update = ProviderUpdate {
            api_key: KeyUpdate::Set(env.api_key.clone()),
            model: env.model.clone(),
            base_url: env.base_url.clone().unwrap_or_default(),
            settings: ModelSettings {
                facts,
                ..env.settings.clone()
            },
            offered: Vec::new(),
        };
        match self.store.adopt(env.kind.id(), &update, &state).await? {
            Adoption::Adopted => {
                tracing::info!(
                    provider = env.kind.id(),
                    "adopted the environment's assistant configuration; manage it in the settings from now on"
                );
                Ok(Some(state))
            }
            Adoption::Declined(stored) => Ok(Some(stored)),
        }
    }

    /// The key a draft may use: its own, or the stored one while the draft's endpoint is the
    /// stored endpoint.
    async fn draft_key(&self, draft: &ProviderDraft) -> Result<String, StoreError> {
        self.state().await?;
        Ok(match draft.api_key.as_deref().map(str::trim) {
            Some(key) => key.to_owned(),
            None => self
                .store
                .get(draft.kind.id())
                .await?
                .filter(|record| same_endpoint(draft.kind, &record.base_url, &draft.base_url))
                .map(|record| record.api_key)
                .unwrap_or_default(),
        })
    }
}

/// A draft as it would run (unmeasured: a connection test needs no facts).
fn draft_config(draft: &ProviderDraft, key: String) -> AssistantConfig {
    AssistantConfig::resolve(
        draft.kind,
        key,
        draft.model(),
        draft.base_url().map(str::to_owned),
        ModelSettings {
            context_window: draft.context_window,
            vision: draft.vision,
            reasoning_effort: draft.reasoning_effort,
            facts: ModelFacts::default(),
        },
    )
}

/// Whether two stored base URLs address the same API.
fn same_endpoint(kind: ProviderKind, a: &str, b: &str) -> bool {
    let normalize = |url: &str| kind.api_base(Some(url.trim()).filter(|url| !url.is_empty()));
    normalize(a) == normalize(b)
}

/// A stored configuration as it would run, or `None` when it cannot (an unknown provider id, a
/// configuration still missing what it needs) — logged.
fn usable_config(record: &ProviderRecord) -> Option<AssistantConfig> {
    let Some(kind) = ProviderKind::from_id(&record.provider) else {
        tracing::warn!(provider = %record.provider, "the stored provider is unknown to this build; the assistant stays off");
        return None;
    };
    if let Some(missing) = missing(kind, record) {
        tracing::warn!(
            provider = kind.id(),
            "the active provider has no {} configured; the assistant stays off",
            missing.noun()
        );
        return None;
    }
    Some(record_config(kind, record))
}

fn record_config(kind: ProviderKind, record: &ProviderRecord) -> AssistantConfig {
    AssistantConfig::resolve(
        kind,
        record.api_key.trim(),
        configured_model(kind, record),
        Some(record.base_url.clone()),
        record.settings.clone(),
    )
}

/// The model a stored configuration runs: its own, or the provider's default.
fn configured_model(kind: ProviderKind, record: &ProviderRecord) -> String {
    match record.model.trim() {
        "" => kind.default_model(),
        model => model.to_owned(),
    }
}

/// What a stored configuration still lacks before it can run.
fn missing(kind: ProviderKind, record: &ProviderRecord) -> Option<Missing> {
    kind.missing(
        &record.api_key,
        Some(&record.base_url),
        &configured_model(kind, record),
    )
}

fn view(record: &ProviderRecord) -> Option<ProviderView> {
    let kind = ProviderKind::from_id(&record.provider)?;
    let config = record_config(kind, record);
    Some(ProviderView {
        kind,
        model: record.model.clone(),
        base_url: record.base_url.clone(),
        settings: record.settings.clone(),
        has_api_key: !record.api_key.trim().is_empty(),
        missing: missing(kind, record),
        profile: config.profile,
    })
}

/// A model's choice id: the provider id, a slash, the model id. Provider ids hold no slash, so
/// the first slash always separates the two (model ids may hold more).
pub(crate) fn choice_id(provider: &str, model: &str) -> String {
    format!("{provider}/{model}")
}

fn choice(id: String, label: String, config: &AssistantConfig) -> ModelChoice {
    ModelChoice {
        id,
        label,
        kind: config.kind,
        model: config.model.clone(),
        vision: config.profile.supports_vision,
        context_window: config.profile.window,
    }
}

/// An offered model as it runs: its provider's endpoint, key, and settings, with the model's own
/// reported facts — while they were measured at that endpoint (facts from another one describe
/// another deployment of the model: the model data stands in until a save measures it again).
/// The operator's image-input declaration names the configured model, so it carries over only to
/// that model.
fn offered_config(
    kind: ProviderKind,
    record: &ProviderRecord,
    offered: &OfferedModel,
) -> AssistantConfig {
    let configured = configured_model(kind, record) == offered.model;
    let facts = if same_endpoint(kind, &offered.measured_at, &record.base_url) {
        offered.facts.clone()
    } else {
        ModelFacts::default()
    };
    AssistantConfig::resolve(
        kind,
        record.api_key.trim(),
        offered.model.clone(),
        Some(record.base_url.clone()),
        ModelSettings {
            vision: configured && record.settings.vision,
            facts,
            ..record.settings.clone()
        },
    )
}

/// The models users may choose now ([`ProviderService::catalog`]): the default first when the
/// operator did not list it, then the offered ones in the operator's order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Catalog {
    choices: Vec<(ModelChoice, AssistantConfig)>,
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
    pub(crate) fn choose(&self, requested: Option<&str>) -> Result<AssistantConfig, Unchosen> {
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
