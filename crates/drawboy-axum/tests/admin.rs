//! The operator's routes: several providers of one kind side by side, and only what the assistant
//! has.

use axum::Router;
use drawboy::mock::start_mock;
use drawboy::{ModelConfig, async_trait};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::{Assistant, Host, HostRefusal, Models, TurnContext, TurnSetup};
use reqwest::Method;
use serde_json::{Value, json};

struct Plain;

#[async_trait]
impl Host for Plain {
    async fn prepare(&self, _turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        Ok(TurnSetup::new("You help."))
    }
}

struct Admin {
    base: String,
    http: reqwest::Client,
}

impl Admin {
    async fn serve(assistant: Assistant) -> Self {
        let app: Router = drawboy_axum::admin_router(assistant);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            base,
            http: reqwest::Client::new(),
        }
    }

    /// The status and the JSON body (`null` when there is none) of a request with `body`.
    async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        (
            response.status().as_u16(),
            response.json().await.unwrap_or(Value::Null),
        )
    }

    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        self.ask(Method::PUT, path, Some(body)).await
    }
}

/// A server of one's own that speaks the OpenAI API, as an operator would set it up.
fn own_server(label: &str, base_url: &str, key: &str) -> Value {
    json!({
        "kind": "openai_compatible", "label": label, "base_url": base_url, "api_key": key,
        "model": "qwen3"
    })
}

#[tokio::test]
async fn two_providers_of_one_kind_stand_side_by_side() {
    let store = InMemoryProviderStore::new();
    let assistant =
        Assistant::builder(Plain, InMemorySessionStore::new(), Models::managed(store)).build();
    let admin = Admin::serve(assistant.clone()).await;
    let (hall, lab) = ("http://hall.invalid/v1", "http://lab.invalid/v1");
    let (status, _) = admin
        .put(
            "/config/providers/hall",
            own_server("The hall's vLLM", hall, "key-h"),
        )
        .await;
    assert_eq!(status, 200);
    let (status, config) = admin
        .put("/config/providers/lab", own_server("", lab, "key-l"))
        .await;
    assert_eq!(status, 200);
    let read = |provider: &Value| {
        ["id", "kind", "label", "base_url"]
            .map(|field| provider[field].as_str().unwrap().to_owned())
    };
    let providers: Vec<_> = config["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(read)
        .collect();
    assert_eq!(
        providers,
        [
            ["hall", "openai_compatible", "The hall's vLLM", hall],
            ["lab", "openai_compatible", "OpenAI-compatible", lab],
        ],
        "an unlabelled provider reads as its kind"
    );
    assert!(!config.to_string().contains("key-h"), "no key is answered");

    let (status, _) = admin
        .put(
            "/config/state",
            json!({ "enabled": true, "active": "hall" }),
        )
        .await;
    assert_eq!(status, 200);
    let offered = json!({ "models": [{ "provider": "lab", "model": "qwen3" }] });
    let (status, config) = admin.put("/config/offered", offered).await;
    assert_eq!(status, 200, "{config}");
    assert_eq!(config["offered"][0]["id"], "lab/qwen3");

    // The same model at two servers: two choices, told apart by their providers.
    let status = assistant.status().await.unwrap();
    let choices: Vec<(&str, &str, &str)> = status
        .models
        .iter()
        .map(|choice| {
            (
                choice.id.as_str(),
                choice.label.as_str(),
                choice.provider_label.as_str(),
            )
        })
        .collect();
    assert_eq!(
        choices,
        [
            ("hall/qwen3", "qwen3", "The hall's vLLM"),
            ("lab/qwen3", "qwen3", "OpenAI-compatible"),
        ]
    );

    let (status, config) = admin
        .ask(Method::DELETE, "/config/providers/lab", None)
        .await;
    assert_eq!(status, 200);
    assert_eq!(config["providers"].as_array().unwrap().len(), 1);
    assert_eq!(config["offered"], json!([]), "its offers went with it");
}

#[tokio::test]
async fn a_provider_is_named_by_its_address_and_keeps_its_kind() {
    let store = InMemoryProviderStore::new();
    let assistant =
        Assistant::builder(Plain, InMemorySessionStore::new(), Models::managed(store)).build();
    let admin = Admin::serve(assistant).await;
    let server = own_server("", "http://hall.invalid/v1", "key-h");
    assert_eq!(
        admin.put("/config/providers/hall", server.clone()).await.0,
        200
    );
    let with = |field: &str, value: Value| {
        let mut body = server.clone();
        body[field] = value;
        body
    };
    let refused = [
        ("hall", with("kind", json!("anthropic")), "another kind"),
        (
            "hall",
            with("kind", json!("no-such-kind")),
            "an unknown kind",
        ),
        ("hall", with("id", json!("lab")), "an id in the body"),
        ("hall", with("lable", json!("typo")), "an unknown field"),
        ("a%2Fb", server.clone(), "an id that holds a slash"),
        (&"x".repeat(129), server.clone(), "an id past its bound"),
    ];
    for (id, body, what) in refused {
        let (status, answer) = admin.put(&format!("/config/providers/{id}"), body).await;
        assert_eq!(
            (status, &answer["error"]["code"]),
            (422, &json!("invalid_request")),
            "{what}: {answer}"
        );
    }
    let (_, config) = admin.ask(Method::GET, "/config", None).await;
    assert_eq!(config["providers"].as_array().unwrap().len(), 1);
    assert_eq!(config["providers"][0]["kind"], "openai_compatible");
}

#[tokio::test]
async fn a_trial_uses_the_key_of_the_provider_it_names() {
    let (provider, config) = start_mock(vec![drawboy::mock::completion("OK")]).await;
    let endpoint = config.base_url().unwrap().to_owned();
    let assistant = Assistant::builder(
        Plain,
        InMemorySessionStore::new(),
        Models::managed(InMemoryProviderStore::new()).with_seed(config),
    )
    .build();
    let admin = Admin::serve(assistant).await;
    let draft = json!({ "kind": "deepseek", "base_url": endpoint });
    let (status, nameless) = admin
        .ask(Method::POST, "/config/test", Some(draft.clone()))
        .await;
    assert_eq!((status, &nameless["ok"]), (200, &json!(false)));
    assert_eq!(provider.calls(), 0, "a draft of no provider has no key");
    let mut named = draft;
    named["id"] = json!("deepseek");
    let (status, tested) = admin.ask(Method::POST, "/config/test", Some(named)).await;
    assert_eq!((status, &tested["ok"]), (200, &json!(true)), "{tested}");
}

#[tokio::test]
async fn the_routes_are_those_of_what_the_assistant_has() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let bare = |models: Models| Assistant::builder(Plain, InMemorySessionStore::new(), models);
    let managed = || Models::from(Models::managed(InMemoryProviderStore::new()));
    let named = || Models::from(config.clone());
    let cases = [
        (
            "both",
            bare(managed()).memory(InMemoryMemoryStore::new()).build(),
            200,
            200,
        ),
        ("providers alone", bare(managed()).build(), 200, 404),
        (
            "memory alone",
            bare(named()).memory(InMemoryMemoryStore::new()).build(),
            404,
            200,
        ),
        ("neither", bare(named()).build(), 404, 404),
        (
            "no model at all",
            bare(None::<ModelConfig>.into()).build(),
            404,
            404,
        ),
    ];
    for (what, assistant, providers, memory) in cases {
        let admin = Admin::serve(assistant).await;
        let get = async |path: &str| admin.ask(Method::GET, path, None).await.0;
        assert_eq!(get("/config").await, providers, "{what}: /config");
        assert_eq!(get("/memories").await, memory, "{what}: /memories");
        assert_eq!(
            get("/memory/policy").await,
            memory,
            "{what}: /memory/policy"
        );
    }
}
