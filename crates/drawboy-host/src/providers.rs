//! Provider configuration: several providers side by side, one active, resolved from the store
//! at every use — configuration is runtime state, so replicas never disagree and a save needs no
//! propagation.
//!
//! A stored API key stays bound to the endpoint it was saved with: a draft that points somewhere
//! else — a connection test, a model listing, or a save — must bring its own key, so a settings
//! call can never carry the stored secret to an address of its choosing.

use std::sync::Arc;
use std::time::Instant;

use drawboy::{
    AssistantConfig, ManagementError, ModelFacts, ModelListing, ModelOption, ModelProbe,
    ModelProfile, ModelSettings, ModelsEndpoint, ProviderKind, ReasoningEffort, Transport,
    list_chat_models, list_ollama_models, probe_model, refresh_model_catalog, resolve_model,
};

use crate::store::{
    AssistantState, KeyUpdate, ProviderRecord, ProviderStore, ProviderUpdate, StoreError,
};

/// One provider this build speaks, as a settings form renders it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderInfo {
    pub kind: ProviderKind,
    /// The model a configuration without one uses.
    pub default_model: String,
    /// Models are listed from the operator's own instance, not a cloud catalog.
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
    /// What the configuration resolves to now.
    pub profile: ModelProfile,
}

/// The whole configuration: what the build speaks, the switch, the active provider, and every
/// stored configuration.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderOverview {
    pub providers: Vec<ProviderInfo>,
    pub enabled: bool,
    pub active: Option<ProviderKind>,
    pub configs: Vec<ProviderView>,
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
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Provider configuration.
#[derive(Clone)]
pub struct ProviderService {
    store: Arc<dyn ProviderStore>,
    /// The environment's configuration, adopted into the store while nothing was ever saved.
    env: Option<AssistantConfig>,
    http: reqwest::Client,
}

impl ProviderService {
    pub(crate) fn new(
        store: Arc<dyn ProviderStore>,
        env: Option<AssistantConfig>,
        http: reqwest::Client,
    ) -> Self {
        Self { store, env, http }
    }

    /// The configuration in effect right now: `None` when the assistant is switched off, no
    /// provider is active, or the active one is unusable (logged — an active provider that
    /// silently does nothing is the failure to avoid).
    pub async fn effective(&self) -> Result<Option<AssistantConfig>, StoreError> {
        let Some(state) = self.state().await? else {
            return Ok(None);
        };
        if !state.enabled {
            return Ok(None);
        }
        let Some(active) = state.active_provider else {
            return Ok(None);
        };
        let Some(record) = self.store.get(&active).await? else {
            tracing::warn!(provider = %active, "the active provider has no stored configuration; the assistant stays off");
            return Ok(None);
        };
        Ok(usable_config(&record))
    }

    /// The whole configuration.
    pub async fn overview(&self) -> Result<ProviderOverview, StoreError> {
        let state = self.state().await?;
        let records = self.store.list().await?;
        Ok(ProviderOverview {
            providers: ProviderKind::ALL
                .into_iter()
                .map(|kind| ProviderInfo {
                    kind,
                    default_model: kind.default_model(),
                    local: kind.profile().models_endpoint == ModelsEndpoint::LocalTags,
                    probes: kind.profile().model_probe != ModelProbe::None,
                })
                .collect(),
            enabled: state.as_ref().is_some_and(|state| state.enabled),
            active: state
                .and_then(|state| state.active_provider)
                .and_then(|id| ProviderKind::from_id(&id)),
            configs: records.iter().filter_map(view).collect(),
        })
    }

    /// Save one provider's configuration, measuring the model's facts with the key it will use.
    /// A save is a draft: no key is required until the provider becomes active.
    pub async fn save(&self, draft: ProviderDraft) -> Result<SavedProvider, ProviderError> {
        self.state().await?;
        if draft.context_window == Some(0) {
            return Err(ProviderError::Invalid(
                "context_window must be a positive number of tokens".to_owned(),
            ));
        }
        let kind = draft.kind;
        let stored = self.store.get(kind.id()).await?;
        let api_key = match draft.api_key.as_deref().map(str::trim) {
            Some("") => KeyUpdate::Clear,
            Some(key) => KeyUpdate::Set(key.to_owned()),
            None => {
                if let Some(stored) = &stored
                    && !stored.api_key.is_empty()
                    && !same_endpoint(kind, &stored.base_url, &draft.base_url)
                {
                    return Err(ProviderError::Invalid(
                        "the stored API key stays bound to its endpoint; enter the key again to use a different one"
                            .to_owned(),
                    ));
                }
                KeyUpdate::Keep
            }
        };
        let key = match &api_key {
            KeyUpdate::Keep => stored.map(|record| record.api_key).unwrap_or_default(),
            KeyUpdate::Clear => String::new(),
            KeyUpdate::Set(key) => key.clone(),
        };
        let model = draft.model.trim().to_owned();
        let (facts, probe_error) = match probe_model(
            &self.http,
            kind,
            draft.base_url(),
            &key,
            &draft.model(),
        )
        .await
        {
            Ok(facts) => (facts, None),
            Err(error) => {
                tracing::warn!(provider = kind.id(), %error, "the model probe failed; saving without facts");
                (ModelFacts::default(), Some(error.to_string()))
            }
        };
        self.store
            .put(
                kind.id(),
                &ProviderUpdate {
                    api_key,
                    model,
                    base_url: draft.base_url.trim().trim_end_matches('/').to_owned(),
                    settings: ModelSettings {
                        context_window: draft.context_window,
                        vision: draft.vision,
                        reasoning_effort: draft.reasoning_effort,
                        facts,
                    },
                },
            )
            .await?;
        Ok(SavedProvider {
            overview: self.overview().await?,
            probe_error,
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
            if record.api_key.trim().is_empty() && kind.requires_api_key() {
                return Err(ProviderError::Invalid(format!(
                    "provider '{}' has no API key configured",
                    kind.id()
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
        if key.is_empty() && draft.kind.requires_api_key() {
            return Ok(ConnectionTest {
                ok: false,
                latency_ms: None,
                error: Some(format!(
                    "provider '{}' needs an API key for this endpoint",
                    draft.kind.id()
                )),
            });
        }
        let config = draft_config(draft, key);
        let failed = |error: String| ConnectionTest {
            ok: false,
            latency_ms: None,
            error: Some(error),
        };
        let transport = match Transport::connect(&config, &self.http) {
            Ok(transport) => transport,
            Err(failure) => return Ok(failed(failure.detail)),
        };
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
        if draft.kind.profile().models_endpoint == ModelsEndpoint::LocalTags {
            let ids = list_ollama_models(&self.http, draft.base_url()).await?;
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
        let key = self
            .draft_key(draft)
            .await
            .map_err(|error| ManagementError::Unreachable(error.to_string()))?;
        list_chat_models(&self.http, draft.kind, draft.base_url(), &key).await
    }

    /// The stored state — adopting the environment's configuration first while nothing was ever
    /// saved. Every operation starts here, so no save can precede (and be overwritten by) the
    /// adoption; nor does the adoption replace a configuration already stored for its provider.
    async fn state(&self) -> Result<Option<AssistantState>, StoreError> {
        if let Some(state) = self.store.state().await? {
            return Ok(Some(state));
        }
        let Some(env) = &self.env else {
            return Ok(None);
        };
        if self.store.get(env.kind.id()).await?.is_none() {
            let facts = probe_model(
                &self.http,
                env.kind,
                env.base_url.as_deref(),
                &env.api_key,
                &env.model,
            )
            .await
            .unwrap_or_default();
            self.store
                .put(
                    env.kind.id(),
                    &ProviderUpdate {
                        api_key: KeyUpdate::Set(env.api_key.clone()),
                        model: env.model.clone(),
                        base_url: env.base_url.clone().unwrap_or_default(),
                        settings: ModelSettings {
                            facts,
                            ..env.settings.clone()
                        },
                    },
                )
                .await?;
        }
        let state = AssistantState {
            enabled: true,
            active_provider: Some(env.kind.id().to_owned()),
        };
        self.store.set_state(&state).await?;
        tracing::info!(
            provider = env.kind.id(),
            "adopted the environment's assistant configuration; manage it in the settings from now on"
        );
        Ok(Some(state))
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
/// missing required key) — logged.
fn usable_config(record: &ProviderRecord) -> Option<AssistantConfig> {
    let Some(kind) = ProviderKind::from_id(&record.provider) else {
        tracing::warn!(provider = %record.provider, "the stored provider is unknown to this build; the assistant stays off");
        return None;
    };
    let api_key = record.api_key.trim();
    if api_key.is_empty() && kind.requires_api_key() {
        tracing::warn!(
            provider = kind.id(),
            "the active provider has no API key; the assistant stays off"
        );
        return None;
    }
    Some(record_config(kind, record))
}

fn record_config(kind: ProviderKind, record: &ProviderRecord) -> AssistantConfig {
    let model = match record.model.trim() {
        "" => kind.default_model(),
        model => model.to_owned(),
    };
    AssistantConfig::resolve(
        kind,
        record.api_key.trim(),
        model,
        Some(record.base_url.clone()),
        record.settings.clone(),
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
        profile: config.profile,
    })
}
