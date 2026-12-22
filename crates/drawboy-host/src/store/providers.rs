//! Provider configurations, the assistant's selection state, and the models offered to users.
//!
//! Configuration is runtime state: read from the store at every use, never cached, so replicas
//! cannot disagree and a settings save needs no propagation.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drawboy::{ApiKey, ModelFacts, ModelSettings};

use super::StoreError;

/// The assistant's global switch and which provider answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantState {
    pub enabled: bool,
    /// The provider's id.
    pub active_provider: Option<String>,
}

/// One stored provider: what an operator set up, by an id of its own. The key never leaves the
/// server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderConfig {
    pub id: String,
    /// What it speaks ([`drawboy::ProviderKind::id`]); it never changes.
    pub kind: String,
    /// What people read for it. Empty: the kind's.
    pub label: String,
    pub api_key: ApiKey,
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
    /// Keep the stored key — only while it is still stored with `base_url`, the endpoint the
    /// save found it bound to (as the store holds it). A key never moves to an endpoint it was
    /// not entered for: when another save moved the provider meanwhile (or removed it), the save
    /// finds [`PutOutcome::Moved`] and writes nothing.
    Keep {
        base_url: String,
    },
    Clear,
    Set(ApiKey),
}

/// One provider save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderUpdate {
    pub kind: String,
    pub label: String,
    pub api_key: KeyUpdate,
    pub model: String,
    pub base_url: String,
    pub settings: ModelSettings,
    /// Facts measured at this update's endpoint for models offered on the provider: they
    /// replace those models' facts, recorded as measured at `base_url`.
    pub offered: Vec<MeasuredModel>,
}

/// What a provider reported about one of its offered models.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeasuredModel {
    pub model: String,
    pub facts: ModelFacts,
}

/// What a provider save found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PutOutcome {
    Saved(Box<ProviderConfig>),
    /// Another save changed the provider meanwhile — the key this one keeps is no longer stored with
    /// the endpoint it validated ([`KeyUpdate::Keep`]), or the id is another kind's: nothing was
    /// written.
    Moved,
}

/// What an adoption found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Adoption {
    /// Nothing had ever been saved: the configuration is stored now.
    Adopted,
    /// A state was stored already (another adoption, or an operator, came first): nothing was
    /// written. The state stored.
    Declined(AssistantState),
}

/// One model the operator offers users besides the default. It rides a stored provider
/// configuration — that provider's endpoint, key, and settings — and goes with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferedModel {
    /// The provider's id.
    pub provider: String,
    pub model: String,
    /// What users see.
    pub label: String,
    /// What the provider reported about this model.
    pub facts: ModelFacts,
    /// The provider endpoint (`base_url`, as stored) `facts` were measured at: facts from
    /// another endpoint describe another deployment of the model.
    pub measured_at: String,
}

/// Provider configurations plus the selection state.
#[async_trait]
pub trait ProviderStore: Send + Sync {
    /// `None`: nothing was ever saved.
    async fn state(&self) -> Result<Option<AssistantState>, StoreError>;
    async fn set_state(&self, state: &AssistantState) -> Result<(), StoreError>;
    async fn list(&self) -> Result<Vec<ProviderConfig>, StoreError>;
    async fn get(&self, id: &str) -> Result<Option<ProviderConfig>, StoreError>;
    /// Create the provider `id`, or replace its configuration (the key per [`KeyUpdate`]) and, in
    /// the same atomic step, the facts of the offered models the update measured. A stored
    /// provider's kind never changes: an update of another kind finds [`PutOutcome::Moved`].
    async fn put(&self, id: &str, update: &ProviderUpdate) -> Result<PutOutcome, StoreError>;
    /// Adopt the configuration an assistant starts with while nothing was ever saved, in one atomic step:
    /// when no state is stored, store `state` and the provider's configuration — unless one is
    /// stored for it already, which stays as it is. A state stored meanwhile wins: the adoption
    /// that finds one writes nothing.
    async fn adopt(
        &self,
        id: &str,
        update: &ProviderUpdate,
        state: &AssistantState,
    ) -> Result<Adoption, StoreError>;
    /// Delete a provider's configuration, clearing the active pointer when it named it and
    /// withdrawing the models offered on it. `false` when there was none.
    async fn delete(&self, id: &str) -> Result<bool, StoreError>;
    /// The offered models, in the operator's order.
    async fn offered(&self) -> Result<Vec<OfferedModel>, StoreError>;
    /// Replace the offered models, keeping their order. Every entry names a stored provider and
    /// a (provider, model) pair appears once — `Permanent` otherwise, and nothing changes.
    /// Concurrent replacements serialize: one list wins whole.
    async fn set_offered(&self, models: &[OfferedModel]) -> Result<(), StoreError>;
}

#[cfg(test)]
mod tests {
    use drawboy::ProviderKind;

    use super::*;
    use crate::ProviderDraft;

    #[test]
    fn nothing_that_holds_a_key_prints_it() {
        let key = || ApiKey::from("sk-secret");
        let config = ProviderConfig {
            id: "ours".to_owned(),
            kind: "deepseek".to_owned(),
            label: String::new(),
            api_key: key(),
            model: String::new(),
            base_url: String::new(),
            settings: ModelSettings::default(),
            updated_at: Utc::now(),
        };
        let update = ProviderUpdate {
            kind: config.kind.clone(),
            label: String::new(),
            api_key: KeyUpdate::Set(key()),
            model: String::new(),
            base_url: String::new(),
            settings: ModelSettings::default(),
            offered: Vec::new(),
        };
        let mut draft = ProviderDraft::new(ProviderKind::Deepseek);
        draft.api_key = Some(key());
        for shown in [
            format!("{config:?}"),
            format!("{:?}", PutOutcome::Saved(Box::new(config.clone()))),
            format!("{:?}", update.api_key),
            format!("{update:?}"),
            format!("{draft:?}"),
        ] {
            assert!(!shown.contains("secret"), "{shown}");
            assert!(shown.contains("ApiKey(***)"), "{shown}");
        }
    }
}
