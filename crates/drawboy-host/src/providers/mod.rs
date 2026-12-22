//! The providers an operator manages: several side by side, one active, resolved from the store
//! at every use — configuration is runtime state, so replicas never disagree and a save needs no
//! propagation. A provider is what the operator set up, by an id of its own ("Our vLLM"); its kind
//! is what it speaks, and an operator may have several of one kind.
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

mod catalog;

use std::sync::Arc;
use std::time::Instant;

use drawboy::{
    ManagementError, Missing, ModelConfig, ModelFacts, ModelListing, ModelProbe, ModelProfile,
    ModelSettings, ModelsEndpoint, ProviderKind, ReasoningEffort, SharedHttpClient, Transport,
    list_chat_models, probe_model, refresh_model_catalog,
};

use crate::id::check_id;
use crate::store::{
    Adoption, AssistantState, KeyUpdate, MeasuredModel, OfferedModel, ProviderConfig,
    ProviderStore, ProviderUpdate, PutOutcome, StoreError,
};

pub use catalog::ModelChoice;
pub(crate) use catalog::{Catalog, Unchosen, choice_id};
use catalog::{configured, kind_of, label_of, missing, offered_config, same_endpoint};

/// A kind of provider this build speaks, as a settings form renders it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProviderKindInfo {
    pub kind: ProviderKind,
    /// The model a configuration without one uses.
    pub default_model: String,
    /// Models are listed from the operator's own server, not a cloud catalog.
    pub local: bool,
    /// The provider reports model facts when a configuration is saved.
    pub probes: bool,
}

/// One stored provider, the key redacted.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ProviderView {
    pub id: String,
    pub kind: ProviderKind,
    /// What people read for it: the operator's label, or the kind's.
    pub label: String,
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
#[non_exhaustive]
pub struct OfferedView {
    /// Its choice id ([`ModelChoice::id`]).
    pub id: String,
    /// The provider's id.
    pub provider: String,
    pub model: String,
    pub label: String,
    /// What the model resolves to on its provider's configuration.
    pub profile: ModelProfile,
}

/// The whole configuration: what the build speaks, the switch, the active provider, every
/// stored provider, and the models offered to users.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ProviderOverview {
    pub kinds: Vec<ProviderKindInfo>,
    pub enabled: bool,
    /// The active provider's id.
    pub active: Option<String>,
    pub providers: Vec<ProviderView>,
    /// In the operator's order.
    pub offered: Vec<OfferedView>,
}

/// One entry of the models offered to users, as a settings form holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct OfferDraft {
    /// The id of the provider it runs on.
    pub provider: String,
    pub model: String,
    /// Empty: the model id.
    pub label: String,
}

impl OfferDraft {
    /// The offer of `model` on the provider `provider`, read by its model id.
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            label: String::new(),
        }
    }
}

/// A provider's configuration as a settings form holds it (possibly unsaved).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProviderDraft {
    pub kind: ProviderKind,
    /// Empty: the kind's.
    pub label: String,
    /// `None`: the key stored for the provider the draft is of (for its stored endpoint only);
    /// `Some("")`: no key.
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
    /// A draft of a provider of `kind`, with everything else as the kind has it.
    pub fn new(kind: ProviderKind) -> Self {
        Self {
            kind,
            label: String::new(),
            api_key: None,
            model: String::new(),
            base_url: String::new(),
            context_window: None,
            vision: false,
            reasoning_effort: None,
        }
    }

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
#[non_exhaustive]
pub struct SavedProvider {
    pub overview: ProviderOverview,
    pub probe_error: Option<String>,
}

/// A connection test's verdict — reachability and credential problems are results, not errors.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnectionTest {
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

/// A draft's model, resolved.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ResolvedModel {
    /// The model the draft names (the provider's default when it names none).
    pub model: String,
    pub profile: ModelProfile,
}

/// Why a configuration change was refused.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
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
    /// Adopted into the store while nothing was ever saved.
    seed: Option<Arc<ModelConfig>>,
    http: SharedHttpClient,
}

impl ProviderService {
    pub(crate) fn new(
        store: Arc<dyn ProviderStore>,
        seed: Option<ModelConfig>,
        http: SharedHttpClient,
    ) -> Self {
        Self {
            store,
            seed: seed.map(Arc::new),
            http,
        }
    }

    /// The models users may choose right now, each resolved to the configuration a turn runs
    /// on. Empty when the assistant is switched off, no provider is active, or the active one
    /// is unusable (logged — an active provider that silently does nothing is the failure to
    /// avoid): the assistant is on exactly when it has a default.
    pub(crate) async fn catalog(&self) -> Result<Catalog, StoreError> {
        let Some(active) = self
            .state()
            .await?
            .filter(|state| state.enabled)
            .and_then(|state| state.active_provider)
        else {
            return Ok(Catalog::default());
        };
        let stored = self.store.list().await?;
        let Some(provider) = stored.iter().find(|provider| provider.id == active) else {
            tracing::warn!(provider = %active, "the active provider has no stored configuration; the assistant stays off");
            return Ok(Catalog::default());
        };
        let Some(kind) = kind_of(provider) else {
            return Ok(Catalog::default());
        };
        if let Some(missing) = missing(kind, provider) {
            tracing::warn!(
                provider = %active,
                "the active provider has no {} configured; the assistant stays off",
                missing.noun()
            );
            return Ok(Catalog::default());
        }
        let offered = self.store.offered().await?;
        Ok(Catalog::managed(
            configured(kind, provider),
            &offered,
            &stored,
        ))
    }

    /// Replace the models offered to users beside the default, measuring each one's facts at
    /// its provider — with that provider's stored key, at its stored endpoint. Every entry names
    /// a configured provider that can be used, once; an empty label is the model id.
    pub async fn offer(&self, drafts: Vec<OfferDraft>) -> Result<SavedProvider, ProviderError> {
        self.state().await?;
        let stored = self.store.list().await?;
        let mut offered: Vec<OfferedModel> = Vec::with_capacity(drafts.len());
        let mut probe_errors = Vec::new();
        for draft in drafts {
            let model = draft.model.trim().to_owned();
            if model.is_empty() {
                return Err(ProviderError::Invalid(
                    "every offered model needs a model id".to_owned(),
                ));
            }
            let provider = stored
                .iter()
                .find(|provider| provider.id == draft.provider)
                .ok_or_else(|| not_configured(&draft.provider))?;
            let kind = known_kind(provider)?;
            if let Some(missing) = kind.missing(&provider.api_key, Some(&provider.base_url), &model)
            {
                return Err(lacks(&provider.id, missing));
            }
            let id = choice_id(&provider.id, &model);
            if offered
                .iter()
                .any(|entry| choice_id(&entry.provider, &entry.model) == id)
            {
                return Err(ProviderError::Invalid(format!("'{id}' is offered twice")));
            }
            let base_url = Some(provider.base_url.trim()).filter(|url| !url.is_empty());
            let facts = match probe_model(
                &self.http,
                kind,
                base_url,
                provider.api_key.trim(),
                &model,
            )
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
                provider: provider.id.clone(),
                model,
                label,
                facts,
                measured_at: provider.base_url.clone(),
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
        let stored = self.store.list().await?;
        let offered = self.store.offered().await?;
        Ok(ProviderOverview {
            kinds: ProviderKind::ALL
                .into_iter()
                .map(|kind| ProviderKindInfo {
                    kind,
                    default_model: kind.default_model(),
                    local: kind.profile().models_endpoint == ModelsEndpoint::LocalTags
                        || kind.profile().requires_endpoint,
                    probes: kind.profile().model_probe != ModelProbe::None,
                })
                .collect(),
            enabled: state.as_ref().is_some_and(|state| state.enabled),
            active: state.and_then(|state| state.active_provider),
            providers: stored.iter().filter_map(view).collect(),
            offered: offered
                .into_iter()
                .filter_map(|entry| {
                    let provider = stored
                        .iter()
                        .find(|provider| provider.id == entry.provider)?;
                    let config = offered_config(provider, &entry)?;
                    Some(OfferedView {
                        id: choice_id(&entry.provider, &entry.model),
                        provider: entry.provider,
                        model: entry.model,
                        label: entry.label,
                        profile: config.profile().clone(),
                    })
                })
                .collect(),
        })
    }

    /// Save the provider `id`, new or stored, measuring the model's facts with the key it will use
    /// — and, when the save moves the provider to another endpoint, the facts of the models offered
    /// on it. A save is a draft: no key is required until the provider becomes active. A stored
    /// provider keeps its kind: what it speaks is what it is.
    pub async fn save(
        &self,
        id: &str,
        draft: ProviderDraft,
    ) -> Result<SavedProvider, ProviderError> {
        self.state().await?;
        check_provider_id(id).map_err(ProviderError::Invalid)?;
        if draft.context_window == Some(0) {
            return Err(ProviderError::Invalid(
                "context_window must be a positive number of tokens".to_owned(),
            ));
        }
        let kind = draft.kind;
        let stored = self.store.get(id).await?;
        if let Some(stored) = &stored
            && stored.kind != kind.id()
        {
            return Err(ProviderError::Invalid(format!(
                "the provider '{id}' is of the kind '{}', and a provider's kind never changes; \
                 set up another one",
                stored.kind
            )));
        }
        let (api_key, key) = key_to_save(&draft, stored.as_ref())?;
        let model = draft.model();
        let mut probe_errors = Vec::new();
        let facts = match probe_model(&self.http, kind, draft.base_url(), &key, &model).await {
            Ok(facts) => facts,
            Err(error) => {
                tracing::warn!(provider = id, %error, "the model probe failed; saving without facts");
                probe_errors.push(error.to_string());
                ModelFacts::default()
            }
        };
        // Facts measured at the old endpoint describe another deployment of the offered models: a
        // save that moves the provider measures them again where they will run.
        let moved = stored
            .as_ref()
            .is_some_and(|stored| !same_endpoint(kind, &stored.base_url, &draft.base_url));
        let offered = if moved {
            self.measure_offered(id, &draft, &key, &mut probe_errors)
                .await?
        } else {
            Vec::new()
        };
        let update = ProviderUpdate {
            kind: kind.id().to_owned(),
            label: draft.label.trim().to_owned(),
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
        match self.store.put(id, &update).await? {
            PutOutcome::Saved(_) => {}
            PutOutcome::Moved => return Err(ProviderError::Conflict),
        }
        Ok(SavedProvider {
            overview: self.overview().await?,
            probe_error: (!probe_errors.is_empty()).then(|| probe_errors.join("; ")),
        })
    }

    /// The facts of the models offered on the provider `id` — but the one `draft` names, which the
    /// save measures itself — at the endpoint of `draft`, reached with `key`.
    async fn measure_offered(
        &self,
        id: &str,
        draft: &ProviderDraft,
        key: &str,
        probe_errors: &mut Vec<String>,
    ) -> Result<Vec<MeasuredModel>, ProviderError> {
        let model = draft.model();
        let mut measured = Vec::new();
        for entry in self.store.offered().await? {
            if entry.provider != id || entry.model == model {
                continue;
            }
            let probed =
                probe_model(&self.http, draft.kind, draft.base_url(), key, &entry.model).await;
            let facts = probed.unwrap_or_else(|error| {
                let id = choice_id(id, &entry.model);
                tracing::warn!(model = %id, %error, "the model probe failed; offering it without facts");
                probe_errors.push(format!("{id}: {error}"));
                ModelFacts::default()
            });
            measured.push(MeasuredModel {
                model: entry.model,
                facts,
            });
        }
        Ok(measured)
    }

    /// Switch the assistant on or off and choose the active provider. The active provider must
    /// be configured and usable, so a switch never leaves the next turn with nothing to talk to.
    pub async fn set_state(
        &self,
        enabled: Option<bool>,
        active: Option<&str>,
    ) -> Result<ProviderOverview, ProviderError> {
        let mut state = self.state().await?.unwrap_or(AssistantState {
            enabled: false,
            active_provider: None,
        });
        if let Some(id) = active {
            let provider = self
                .store
                .get(id)
                .await?
                .ok_or_else(|| not_configured(id))?;
            if let Some(missing) = missing(known_kind(&provider)?, &provider) {
                return Err(lacks(id, missing));
            }
            state.active_provider = Some(id.to_owned());
        }
        if let Some(enabled) = enabled {
            state.enabled = enabled;
        }
        self.store.set_state(&state).await?;
        Ok(self.overview().await?)
    }

    /// Delete the provider `id` and what is offered on it (the active pointer clears with it).
    pub async fn delete(&self, id: &str) -> Result<ProviderOverview, StoreError> {
        self.state().await?;
        self.store.delete(id).await?;
        self.overview().await
    }

    /// One minimal completion against the draft, end to end. `stored` names the provider the draft
    /// is of, where it is a stored one's: the draft may use its key.
    pub async fn test(
        &self,
        stored: Option<&str>,
        draft: &ProviderDraft,
    ) -> Result<ConnectionTest, StoreError> {
        let key = self.draft_key(stored, draft).await?;
        if let Some(missing) = draft.kind.missing(&key, draft.base_url(), &draft.model()) {
            return Ok(ConnectionTest {
                ok: false,
                latency_ms: None,
                error: Some(format!(
                    "{} has no {} configured",
                    draft.kind.label(),
                    missing.noun()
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
    pub async fn resolve(
        &self,
        stored: Option<&str>,
        draft: &ProviderDraft,
    ) -> Result<ResolvedModel, StoreError> {
        refresh_model_catalog(&self.http).await;
        let key = self.draft_key(stored, draft).await?;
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
            profile: drawboy::resolve_model(draft.kind, &model, &settings),
            model,
        })
    }

    /// The models the draft could use: the local instance's tags (Ollama), or the provider's own
    /// listing with a key, curated — the models.dev catalog without one.
    pub async fn models(
        &self,
        stored: Option<&str>,
        draft: &ProviderDraft,
    ) -> Result<ModelListing, ManagementError> {
        let key = self
            .draft_key(stored, draft)
            .await
            .map_err(|error| ManagementError::Unreachable(error.to_string()))?;
        refresh_model_catalog(&self.http).await;
        list_chat_models(&self.http, draft.kind, draft.base_url(), &key).await
    }

    /// The stored state — adopting the seed first while nothing was ever saved. Every operation
    /// starts here, so no save precedes the adoption; and the adoption is one atomic step that
    /// loses to any state stored meanwhile, so a slow replica's adoption never overwrites what an
    /// operator did after a faster one's. Nor does it replace a provider already stored under its
    /// id.
    async fn state(&self) -> Result<Option<AssistantState>, StoreError> {
        if let Some(state) = self.store.state().await? {
            return Ok(Some(state));
        }
        let Some(seed) = &self.seed else {
            return Ok(None);
        };
        let id = seed.provider();
        if let Err(problem) = check_provider_id(id) {
            tracing::error!(%problem, "the model the assistant was started with is not adopted");
            return Ok(None);
        }
        // Measured only for a configuration the adoption would store.
        let facts = if self.store.get(id).await?.is_none() {
            probe_model(
                &self.http,
                seed.kind(),
                seed.base_url(),
                seed.api_key(),
                seed.model(),
            )
            .await
            .unwrap_or_default()
        } else {
            ModelFacts::default()
        };
        let state = AssistantState {
            enabled: true,
            active_provider: Some(id.to_owned()),
        };
        let update = ProviderUpdate {
            kind: seed.kind().id().to_owned(),
            label: seed.provider_label().to_owned(),
            api_key: KeyUpdate::Set(seed.api_key().to_owned()),
            model: seed.model().to_owned(),
            base_url: seed.base_url().unwrap_or_default().to_owned(),
            settings: ModelSettings {
                facts,
                ..seed.settings().clone()
            },
            offered: Vec::new(),
        };
        match self.store.adopt(id, &update, &state).await? {
            Adoption::Adopted => {
                tracing::info!(
                    provider = id,
                    "adopted the model the assistant was started with; its operator manages it from now on"
                );
                Ok(Some(state))
            }
            Adoption::Declined(stored) => Ok(Some(stored)),
        }
    }

    /// The key a draft may use: its own, or that of the provider `stored` while the draft's
    /// endpoint is the stored one.
    async fn draft_key(
        &self,
        stored: Option<&str>,
        draft: &ProviderDraft,
    ) -> Result<String, StoreError> {
        self.state().await?;
        if let Some(key) = draft.api_key.as_deref() {
            return Ok(key.trim().to_owned());
        }
        let Some(id) = stored else {
            return Ok(String::new());
        };
        Ok(self
            .store
            .get(id)
            .await?
            .filter(|provider| provider.kind == draft.kind.id())
            .filter(|provider| same_endpoint(draft.kind, &provider.base_url, &draft.base_url))
            .map(|provider| provider.api_key)
            .unwrap_or_default())
    }
}

/// What a stored provider speaks, where this build knows it.
fn known_kind(provider: &ProviderConfig) -> Result<ProviderKind, ProviderError> {
    kind_of(provider).ok_or_else(|| {
        ProviderError::Invalid(format!(
            "the provider '{}' is of the kind '{}', which this server does not speak",
            provider.id, provider.kind
        ))
    })
}

/// Check an id an operator or a host gives a provider.
fn check_provider_id(id: &str) -> Result<(), String> {
    check_id("a provider's id", id)?;
    if id.contains('/') {
        return Err("a provider's id holds no '/': it ends where a model's begins".to_owned());
    }
    Ok(())
}

fn not_configured(id: &str) -> ProviderError {
    ProviderError::Invalid(format!("provider '{id}' is not configured"))
}

fn lacks(id: &str, missing: Missing) -> ProviderError {
    ProviderError::Invalid(format!(
        "provider '{id}' has no {} configured",
        missing.noun()
    ))
}

/// A draft as it would run (unmeasured: a connection test needs no facts).
fn draft_config(draft: &ProviderDraft, key: String) -> ModelConfig {
    ModelConfig::new(draft.kind, key, draft.model())
        .with_base_url(&draft.base_url)
        .with_settings(ModelSettings {
            context_window: draft.context_window,
            vision: draft.vision,
            reasoning_effort: draft.reasoning_effort,
            facts: ModelFacts::default(),
        })
}

fn view(provider: &ProviderConfig) -> Option<ProviderView> {
    let kind = kind_of(provider)?;
    Some(ProviderView {
        id: provider.id.clone(),
        kind,
        label: label_of(provider, kind),
        model: provider.model.clone(),
        base_url: provider.base_url.clone(),
        settings: provider.settings.clone(),
        has_api_key: !provider.api_key.trim().is_empty(),
        missing: missing(kind, provider),
        profile: configured(kind, provider).profile().clone(),
    })
}

/// What a save of `draft` does to the key `stored` holds, and the key the provider then has.
fn key_to_save(
    draft: &ProviderDraft,
    stored: Option<&ProviderConfig>,
) -> Result<(KeyUpdate, String), ProviderError> {
    match draft.api_key.as_deref().map(str::trim) {
        Some("") => Ok((KeyUpdate::Clear, String::new())),
        Some(key) => Ok((KeyUpdate::Set(key.to_owned()), key.to_owned())),
        None => match stored {
            Some(stored) if !stored.api_key.is_empty() => {
                if !same_endpoint(draft.kind, &stored.base_url, &draft.base_url) {
                    return Err(ProviderError::Invalid(
                        "the stored API key stays bound to its endpoint; enter the key again to use a different one"
                            .to_owned(),
                    ));
                }
                let kept = KeyUpdate::Keep {
                    base_url: stored.base_url.clone(),
                };
                Ok((kept, stored.api_key.clone()))
            }
            // No key is stored: there is nothing to keep.
            _ => Ok((KeyUpdate::Clear, String::new())),
        },
    }
}
