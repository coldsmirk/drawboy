//! Provider configurations and the assistant's selection state.
//!
//! Configuration is runtime state: read from the store at every use, never cached, so replicas
//! cannot disagree and a settings save needs no propagation.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drawboy::ModelSettings;

use super::StoreError;

/// The assistant's global switch and which provider answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantState {
    pub enabled: bool,
    /// A provider id ([`drawboy::ProviderKind::id`]).
    pub active_provider: Option<String>,
}

/// One stored provider configuration. The key is stored as entered and never leaves the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderRecord {
    /// The provider id ([`drawboy::ProviderKind::id`]).
    pub provider: String,
    pub api_key: String,
    /// Empty: the provider's default model.
    pub model: String,
    /// Empty: the provider's default endpoint.
    pub base_url: String,
    /// The operator's model settings and the provider's reported facts.
    pub settings: ModelSettings,
    pub updated_at: DateTime<Utc>,
}

/// What a save does with the stored key (the client never sees it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyUpdate {
    Keep,
    Clear,
    Set(String),
}

/// One provider save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderUpdate {
    pub api_key: KeyUpdate,
    pub model: String,
    pub base_url: String,
    pub settings: ModelSettings,
}

/// Provider configurations plus the selection state.
#[async_trait]
pub trait ProviderStore: Send + Sync {
    /// `None`: nothing was ever saved.
    async fn state(&self) -> Result<Option<AssistantState>, StoreError>;
    async fn set_state(&self, state: &AssistantState) -> Result<(), StoreError>;
    async fn list(&self) -> Result<Vec<ProviderRecord>, StoreError>;
    async fn get(&self, provider: &str) -> Result<Option<ProviderRecord>, StoreError>;
    /// Create or replace a provider's configuration (the key per [`KeyUpdate`]).
    async fn put(
        &self,
        provider: &str,
        update: &ProviderUpdate,
    ) -> Result<ProviderRecord, StoreError>;
    /// Delete a provider's configuration, clearing the active pointer when it named it.
    /// `false` when there was none.
    async fn delete(&self, provider: &str) -> Result<bool, StoreError>;
}
