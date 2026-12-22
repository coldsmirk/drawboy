//! Provider configuration under concurrency and endpoint moves: a stored key never lands on an
//! endpoint it was not entered for, a late adoption never overwrites an operator, and an offered
//! model's facts belong to the endpoint they were measured at.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Json;
use axum::routing::post;
use drawboy::{ApiKey, ProviderKind};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::store::{
    Adoption, AssistantState, KeyUpdate, OfferedModel, ProviderConfig, ProviderStore,
    ProviderUpdate, PutOutcome, StoreError,
};
use drawboy_host::{
    Assistant, Host, HostRefusal, Models, OfferDraft, ProviderDraft, ProviderError, TurnContext,
    TurnSetup,
};
use serde_json::{Value, json};

struct Plain;

#[async_trait]
impl Host for Plain {
    async fn prepare(&self, _turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        Ok(TurnSetup::new("You help."))
    }
}

/// Another operator's write, landing between a service's read and its own write.
struct Meanwhile {
    provider: String,
    update: ProviderUpdate,
    state: Option<AssistantState>,
}

/// A provider store that lets [`Meanwhile`] in right before the next put or adoption.
#[derive(Clone, Default)]
struct Interleaved {
    inner: InMemoryProviderStore,
    meanwhile: Arc<Mutex<Option<Meanwhile>>>,
}

impl Interleaved {
    async fn let_in(&self) {
        let meanwhile = self.meanwhile.lock().unwrap().take();
        if let Some(meanwhile) = meanwhile {
            self.inner
                .put(&meanwhile.provider, &meanwhile.update)
                .await
                .unwrap();
            if let Some(state) = &meanwhile.state {
                self.inner.set_state(state).await.unwrap();
            }
        }
    }
}

#[async_trait]
impl ProviderStore for Interleaved {
    async fn state(&self) -> Result<Option<AssistantState>, StoreError> {
        self.inner.state().await
    }

    async fn set_state(&self, state: &AssistantState) -> Result<(), StoreError> {
        self.inner.set_state(state).await
    }

    async fn list(&self) -> Result<Vec<ProviderConfig>, StoreError> {
        self.inner.list().await
    }

    async fn get(&self, id: &str) -> Result<Option<ProviderConfig>, StoreError> {
        self.inner.get(id).await
    }

    async fn put(&self, id: &str, update: &ProviderUpdate) -> Result<PutOutcome, StoreError> {
        self.let_in().await;
        self.inner.put(id, update).await
    }

    async fn adopt(
        &self,
        id: &str,
        update: &ProviderUpdate,
        state: &AssistantState,
    ) -> Result<Adoption, StoreError> {
        self.let_in().await;
        self.inner.adopt(id, update, state).await
    }

    async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        self.inner.delete(id).await
    }

    async fn offered(&self) -> Result<Vec<OfferedModel>, StoreError> {
        self.inner.offered().await
    }

    async fn set_offered(&self, models: &[OfferedModel]) -> Result<(), StoreError> {
        self.inner.set_offered(models).await
    }
}

fn assistant(
    providers: impl ProviderStore + 'static,
    env: Option<drawboy::ModelConfig>,
) -> Assistant {
    Assistant::builder(
        Plain,
        InMemorySessionStore::new(),
        Models::managed(providers).with_seed(env),
    )
    .memory(InMemoryMemoryStore::new())
    .build()
}

fn draft(kind: ProviderKind, api_key: Option<&str>, base_url: &str) -> ProviderDraft {
    let mut draft = ProviderDraft::new(kind);
    draft.api_key = api_key.map(ApiKey::from);
    draft.base_url = base_url.to_owned();
    draft
}

#[tokio::test]
async fn a_save_racing_a_move_of_its_provider_carries_no_key_across() {
    let store = Interleaved::default();
    let assistant = assistant(store.clone(), None);
    assistant
        .providers()
        .unwrap()
        .save(
            "deepseek",
            draft(ProviderKind::Deepseek, Some("key-a"), "https://a.invalid"),
        )
        .await
        .unwrap();
    // While the first operator re-saves endpoint A without re-entering its key, another moves
    // the provider to endpoint B with B's key.
    *store.meanwhile.lock().unwrap() = Some(Meanwhile {
        provider: "deepseek".to_owned(),
        update: ProviderUpdate {
            kind: "deepseek".to_owned(),
            label: String::new(),
            api_key: KeyUpdate::Set("key-b".into()),
            model: String::new(),
            base_url: "https://b.invalid".to_owned(),
            settings: Default::default(),
            offered: Vec::new(),
        },
        state: None,
    });
    let resaved = assistant
        .providers()
        .unwrap()
        .save(
            "deepseek",
            draft(ProviderKind::Deepseek, None, "https://a.invalid"),
        )
        .await;
    assert!(matches!(resaved, Err(ProviderError::Conflict)));
    let record = store.inner.get("deepseek").await.unwrap().unwrap();
    assert_eq!(
        (record.base_url.as_str(), record.api_key.expose()),
        ("https://b.invalid", "key-b"),
        "B's key stays with B's endpoint"
    );
}

#[tokio::test]
async fn a_late_adoption_leaves_the_operators_configuration_alone() {
    let store = Interleaved::default();
    let (_provider, env) = drawboy::mock::start_mock(Vec::new()).await;
    let assistant = assistant(store.clone(), Some(env));
    // A faster replica adopted the environment, and an operator then saved their own key and
    // switched the assistant off — all before this replica's adoption lands.
    let operator = AssistantState {
        enabled: false,
        active_provider: Some("deepseek".to_owned()),
    };
    *store.meanwhile.lock().unwrap() = Some(Meanwhile {
        provider: "deepseek".to_owned(),
        update: ProviderUpdate {
            kind: "deepseek".to_owned(),
            label: String::new(),
            api_key: KeyUpdate::Set("operator-key".into()),
            model: "deepseek-v4-flash".to_owned(),
            base_url: String::new(),
            settings: Default::default(),
            offered: Vec::new(),
        },
        state: Some(operator.clone()),
    });
    let status = assistant.status().await.unwrap();
    assert!(!status.enabled, "the operator switched it off");
    assert_eq!(store.inner.state().await.unwrap(), Some(operator));
    let record = store.inner.get("deepseek").await.unwrap().unwrap();
    assert_eq!(record.api_key, ApiKey::from("operator-key"));
    assert_eq!(record.model, "deepseek-v4-flash");
}

/// An Ollama daemon's `/api/show`: every model the same window and image input.
async fn ollama(window: u64, vision: bool) -> String {
    let show = move || async move {
        let capabilities: Vec<&str> = if vision {
            vec!["completion", "vision"]
        } else {
            vec!["completion"]
        };
        Json(json!({
            "capabilities": capabilities,
            "model_info": { "llama.context_length": window },
        }))
    };
    let app = axum::Router::new().route("/api/show", post(move |_body: Json<Value>| show()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

#[tokio::test]
async fn an_offered_models_facts_follow_its_provider_to_a_new_endpoint() {
    let (a, b) = (ollama(131_072, true).await, ollama(8_192, false).await);
    let assistant = assistant(InMemoryProviderStore::new(), None);
    let providers = assistant.providers().unwrap();
    providers
        .save("ollama", {
            let mut draft = draft(ProviderKind::Ollama, None, &a);
            draft.model = "base".to_owned();
            draft
        })
        .await
        .unwrap();
    providers
        .set_state(Some(true), Some("ollama"))
        .await
        .unwrap();
    providers
        .offer(vec![OfferDraft::new("ollama", "alt")])
        .await
        .unwrap();
    let alt = |status: &drawboy_host::Status| {
        let choice = status
            .models
            .iter()
            .find(|choice| choice.model == "alt")
            .expect("alt is offered")
            .clone();
        (choice.context_window, choice.vision)
    };
    assert_eq!(alt(&assistant.status().await.unwrap()), (131_072, true));

    // The provider moves to endpoint B, whose deployment is smaller and blind: the offered model
    // is measured again there, not left advertising A's.
    providers
        .save("ollama", {
            let mut draft = draft(ProviderKind::Ollama, None, &b);
            draft.model = "base".to_owned();
            draft
        })
        .await
        .unwrap();
    assert_eq!(alt(&assistant.status().await.unwrap()), (8_192, false));
}
