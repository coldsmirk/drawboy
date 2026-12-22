//! Where an assistant's models come from.

use std::sync::Arc;

use drawboy::{ModelConfig, SharedHttpClient};

use crate::providers::{Catalog, ProviderService};
use crate::store::{ProviderStore, StoreError};

/// The models an assistant runs on: one the host names, or those an operator manages.
///
/// ```
/// # use drawboy::{ModelConfig, ProviderKind};
/// # use drawboy_host::Models;
/// // One model, named in code — or none, where the environment names none: the assistant is off.
/// let named: Models = ModelConfig::new(ProviderKind::Deepseek, "sk-…", "deepseek-v4-pro").into();
/// let read: Models = ModelConfig::from_env("MYAPP_ASSISTANT").into();
/// ```
pub struct Models(Source);

enum Source {
    Named(Option<ModelConfig>),
    Managed(ManagedModels),
}

impl Models {
    /// The providers and models an operator manages, kept in `store` and edited through
    /// [`ProviderService`].
    pub fn managed(store: impl ProviderStore + 'static) -> ManagedModels {
        ManagedModels {
            store: Arc::new(store),
            seed: None,
        }
    }

    pub(crate) fn into_source(self, http: &SharedHttpClient) -> ModelSource {
        match self.0 {
            Source::Named(config) => ModelSource::Named(Catalog::of(config)),
            Source::Managed(ManagedModels { store, seed }) => {
                ModelSource::Managed(ProviderService::new(store, seed, http.clone()))
            }
        }
    }
}

/// The models an operator manages ([`Models::managed`]): what [`crate::Assistant::builder`] takes as
/// it takes any [`Models`].
pub struct ManagedModels {
    store: Arc<dyn ProviderStore>,
    seed: Option<ModelConfig>,
}

impl ManagedModels {
    /// Start from `seed` where nothing was ever saved: it is adopted into the store once, and the
    /// operator's from then on.
    pub fn with_seed(mut self, seed: impl Into<Option<ModelConfig>>) -> Self {
        self.seed = seed.into();
        self
    }
}

impl From<ManagedModels> for Models {
    fn from(managed: ManagedModels) -> Self {
        Self(Source::Managed(managed))
    }
}

impl From<ModelConfig> for Models {
    fn from(config: ModelConfig) -> Self {
        Some(config).into()
    }
}

impl From<Option<ModelConfig>> for Models {
    fn from(config: Option<ModelConfig>) -> Self {
        Self(Source::Named(config))
    }
}

/// What the runtime asks for its models.
pub(crate) enum ModelSource {
    Named(Catalog),
    Managed(ProviderService),
}

impl ModelSource {
    /// The models users may choose right now.
    pub(crate) async fn catalog(&self) -> Result<Catalog, StoreError> {
        match self {
            ModelSource::Named(catalog) => Ok(catalog.clone()),
            ModelSource::Managed(providers) => providers.catalog().await,
        }
    }
}
