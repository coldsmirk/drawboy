//! A host's "no" over HTTP: its own code and words, with the status of what it is about; and of a
//! host that failed, only that it did.

use std::sync::Mutex;
use std::time::Duration;

use axum::Extension;
use drawboy::mock::start_mock;
use drawboy::{AskQuestion, ToolSet, async_trait};
use drawboy_host::in_memory::InMemorySessionStore;
use drawboy_host::{Assistant, Host, HostRefusal, Principal, TurnContext, TurnSetup};
use serde_json::{Value, json};

/// Answers once, as it was told to.
struct Deciding(Mutex<Option<Result<TurnSetup, HostRefusal>>>);

#[async_trait]
impl Host for Deciding {
    async fn prepare(&self, _turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        let answer = self.0.lock().unwrap().take();
        answer.expect("asked once")
    }
}

/// What a client is answered whose message the host answers with `answer`.
async fn refused_with(answer: Result<TurnSetup, HostRefusal>) -> (u16, Option<String>, Value) {
    let (_provider, config) = start_mock(Vec::new()).await;
    let host = Deciding(Mutex::new(Some(answer)));
    let assistant = Assistant::builder(host, InMemorySessionStore::new(), config).build();
    let app = drawboy_axum::chat_router(assistant).layer(Extension(Principal::new("alice")));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let response = reqwest::Client::new()
        .post(format!("http://{address}/chat"))
        .json(&json!({ "message": "hi" }))
        .send()
        .await
        .unwrap();
    let retry_after = response
        .headers()
        .get("retry-after")
        .map(|value| value.to_str().unwrap().to_owned());
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap();
    (status, retry_after, body["error"].clone())
}

#[tokio::test]
async fn a_refusal_reads_in_the_hosts_own_code_and_words() {
    let (code, message) = ("the_hosts_code", "The host's words, 照原样.");
    let cases = [
        (HostRefusal::invalid(code, message), 422),
        (HostRefusal::forbidden(code, message), 403),
        (HostRefusal::conflict(code, message), 409),
        (HostRefusal::too_many_requests(code, message), 429),
    ];
    for (refusal, expected) in cases {
        let (status, retry_after, error) = refused_with(Err(refusal)).await;
        assert_eq!((status, retry_after), (expected, None));
        assert_eq!(error, json!({ "code": code, "message": message }));
    }
}

#[tokio::test]
async fn a_refusal_says_when_to_ask_again_in_whole_seconds() {
    let cases = [
        (
            HostRefusal::too_many_requests("quota_spent", "Used up."),
            429,
        ),
        (
            HostRefusal::unavailable("the quota's database is restarting"),
            503,
        ),
    ];
    for (refusal, expected) in cases {
        let refusal = refusal.with_retry_after(Duration::from_millis(1_500));
        let (status, retry_after, _) = refused_with(Err(refusal)).await;
        assert_eq!((status, retry_after.as_deref()), (expected, Some("2")));
    }
}

#[tokio::test]
async fn a_failure_of_the_host_is_told_without_its_cause() {
    let fault = std::io::Error::other("db-7.internal refused").into();
    let (status, _, error) = refused_with(Err(fault)).await;
    assert_eq!(status, 503);
    assert_eq!(error["code"], "host_unavailable");
    assert!(!error.to_string().contains("db-7"), "{error}");
}

#[tokio::test]
async fn tools_that_cannot_serve_a_turn_are_the_servers_fault() {
    let tools = ToolSet::new().tool(AskQuestion).tool(AskQuestion);
    let (status, _, error) = refused_with(Ok(TurnSetup::new("").with_tools(tools))).await;
    assert_eq!(status, 500);
    assert_eq!(error["code"], "invalid_tools");
}
