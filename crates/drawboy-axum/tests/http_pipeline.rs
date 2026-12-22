//! The REST surface over real HTTP: an axum server mounting both routers behind a test
//! authentication layer, the in-memory stores, and the scripted mock provider.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::extract::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use drawboy::mock::{
    ScriptedResponse, finish_chunk_with_usage, sse, start_mock, text_chunk, tool_call_parts,
};
use drawboy::{Tool, ToolContext, ToolEffect, ToolError, ToolOutput, ToolSet, async_trait};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::{Assistant, Host, MemoryTools, Principal, TurnContext};
use futures::StreamExt;
use serde_json::{Value, json};

struct SaveNote(Arc<AtomicUsize>);

#[async_trait]
impl Tool for SaveNote {
    fn name(&self) -> &str {
        "save_note"
    }

    fn description(&self) -> &str {
        "Save a note."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "title": { "type": "string" } } })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "saved": true }).into())
    }
}

struct NotesHost(Arc<AtomicUsize>);

impl Host for NotesHost {
    fn system_prompt(&self) -> &str {
        "You take notes."
    }

    fn tools(&self, _turn: &TurnContext, _memory: &MemoryTools) -> ToolSet {
        ToolSet::new().tool_requiring_approval(SaveNote(self.0.clone()))
    }
}

/// The test's authentication: the `x-user` header names the principal.
async fn authenticate(mut request: Request, next: Next) -> Response {
    if let Some(user) = request
        .headers()
        .get("x-user")
        .and_then(|value| value.to_str().ok())
    {
        let principal = Principal::new(user);
        request.extensions_mut().insert(principal);
    }
    next.run(request).await
}

struct Server {
    base: String,
    http: reqwest::Client,
    saves: Arc<AtomicUsize>,
}

impl Server {
    async fn start(responses: Vec<ScriptedResponse>) -> Self {
        let (_provider, config) = start_mock(responses).await;
        let saves = Arc::new(AtomicUsize::new(0));
        let assistant = Assistant::builder(NotesHost(saves.clone()))
            .sessions(InMemorySessionStore::new())
            .providers(InMemoryProviderStore::new())
            .memories(InMemoryMemoryStore::new())
            .env_bootstrap(Some(config))
            .build();
        let app = Router::new()
            .nest(
                "/assistant",
                drawboy_axum::chat_router(assistant.clone())
                    .layer(middleware::from_fn(authenticate)),
            )
            .nest("/admin", drawboy_axum::admin_router(assistant));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            base: format!("http://{address}"),
            http: reqwest::Client::new(),
            saves,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn as_user(&self, method: reqwest::Method, path: &str, user: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, self.url(path))
            .header("x-user", user)
    }

    /// Send a chat message as `user`, answering every card with `answer`, and collect the
    /// frames.
    async fn chat(&self, user: &str, body: Value, answer: Option<Value>) -> Vec<Value> {
        let response = self
            .as_user(reqwest::Method::POST, "/assistant/chat", user)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["x-drawboy-protocol"], "5");
        let mut stream = response.bytes_stream();
        let mut buffer = String::new();
        let mut frames = Vec::new();
        let mut session_id = String::new();
        while let Some(chunk) = stream.next().await {
            buffer.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
            while let Some(end) = buffer.find("\n\n") {
                let event: String = buffer.drain(..end + 2).collect();
                let Some(data) = event.lines().find_map(|line| line.strip_prefix("data: ")) else {
                    continue;
                };
                let frame: Value = serde_json::from_str(data).unwrap();
                if frame["type"] == "turn_start" {
                    session_id = frame["session_id"].as_str().unwrap().to_owned();
                }
                if frame["type"] == "interaction_request"
                    && let Some(answer) = &answer
                {
                    let path = format!(
                        "/assistant/sessions/{session_id}/interactions/{}",
                        frame["interaction"]["id"].as_str().unwrap()
                    );
                    let reply = self
                        .as_user(reqwest::Method::POST, &path, user)
                        .json(answer)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(reply.status(), 200);
                    let body: Value = reply.json().await.unwrap();
                    assert_eq!(body["delivery"], "delivered");
                }
                frames.push(frame);
            }
        }
        frames
    }
}

fn reply(text: &str) -> ScriptedResponse {
    sse(&[text_chunk(text), finish_chunk_with_usage("stop", 100, 5)])
}

async fn error_of(response: reqwest::Response) -> (u16, Value) {
    let status = response.status().as_u16();
    // A refusal is drawboy's own, recognizably: the protocol header rides on errors too.
    assert_eq!(response.headers()["x-drawboy-protocol"], "5");
    let body: Value = response.json().await.unwrap();
    (status, body["error"].clone())
}

#[tokio::test]
async fn a_turn_streams_and_reads_back_over_http() {
    let server = Server::start(vec![reply("Noted.")]).await;
    let frames = server
        .chat(
            "alice",
            json!({ "message": "Remember the milk", "message_id": "m-1" }),
            None,
        )
        .await;
    assert_eq!(frames.first().unwrap()["type"], "turn_start");
    assert_eq!(frames.first().unwrap()["position"], 0);
    assert_eq!(
        frames.last().unwrap(),
        &json!({ "type": "finish", "reason": "stop" })
    );
    let session_id = frames[0]["session_id"].as_str().unwrap();

    let response = server
        .as_user(
            reqwest::Method::GET,
            &format!("/assistant/sessions/{session_id}?since=0"),
            "alice",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()["x-drawboy-protocol"], "5");
    let detail: Value = response.json().await.unwrap();
    assert_eq!(detail["last_message_id"], "m-1");
    assert_eq!(detail["length"], 2);
    assert_eq!(detail["turn_active"], false);
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);

    let list: Value = server
        .as_user(reqwest::Method::GET, "/assistant/sessions", "alice")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list["sessions"][0]["title"], "Remember the milk");
    assert_eq!(list["next_cursor"], Value::Null);
}

#[tokio::test]
async fn the_chat_side_requires_a_principal_and_scopes_by_it() {
    let server = Server::start(vec![reply("Mine.")]).await;
    // Every chat route fails closed without one — the deployment-wide status included.
    for path in ["/assistant/sessions", "/assistant/status"] {
        let response = server.http.get(server.url(path)).send().await.unwrap();
        let (status, error) = error_of(response).await;
        assert_eq!(status, 401, "{path}");
        assert_eq!(error["code"], "unauthenticated");
    }

    let frames = server
        .chat("alice", json!({ "message": "secret" }), None)
        .await;
    let session_id = frames[0]["session_id"].as_str().unwrap();
    let response = server
        .as_user(
            reqwest::Method::GET,
            &format!("/assistant/sessions/{session_id}"),
            "bob",
        )
        .send()
        .await
        .unwrap();
    let (status, error) = error_of(response).await;
    assert_eq!(status, 404);
    assert_eq!(error["code"], "not_found");
}

#[tokio::test]
async fn request_errors_answer_in_the_one_error_shape() {
    let server = Server::start(Vec::new()).await;
    let send = |body: reqwest::Body| {
        server
            .as_user(reqwest::Method::POST, "/assistant/chat", "alice")
            .header("content-type", "application/json")
            .body(body)
            .send()
    };
    let (status, error) = error_of(send("{not json".into()).await.unwrap()).await;
    assert_eq!(status, 400);
    assert_eq!(error["code"], "invalid_request");
    // A v1 field name is refused, not silently ignored.
    let (status, error) = error_of(
        send(
            json!({ "message": "hi", "client_message_id": "m" })
                .to_string()
                .into(),
        )
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, 422);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("client_message_id")
    );
    let (status, error) = error_of(
        send(json!({ "message": "  " }).to_string().into())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(error["code"], "invalid_request");
    let oversized = "x".repeat(70 * 1024);
    let response = server
        .as_user(
            reqwest::Method::POST,
            "/assistant/sessions/s/interactions/i",
            "alice",
        )
        .header("content-type", "application/json")
        .body(oversized)
        .send()
        .await
        .unwrap();
    let (status, error) = error_of(response).await;
    assert_eq!(status, 413);
    assert_eq!(error["code"], "payload_too_large");
}

#[tokio::test]
async fn cards_are_answered_on_their_session() {
    let server = Server::start(vec![
        sse(&[
            tool_call_parts(0, Some("c1"), Some("save_note"), r#"{"title":"Hello"}"#),
            finish_chunk_with_usage("tool_calls", 100, 5),
        ]),
        reply("Saved."),
    ])
    .await;
    let frames = server
        .chat(
            "alice",
            json!({ "message": "save it" }),
            Some(json!({ "approved": true })),
        )
        .await;
    assert_eq!(frames.last().unwrap()["reason"], "stop");
    assert_eq!(server.saves.load(Ordering::SeqCst), 1);
    let session_id = frames[0]["session_id"].as_str().unwrap();

    // A card that no longer waits.
    let response = server
        .as_user(
            reqwest::Method::POST,
            &format!("/assistant/sessions/{session_id}/interactions/gone"),
            "alice",
        )
        .json(&json!({ "approved": true }))
        .send()
        .await
        .unwrap();
    let (status, error) = error_of(response).await;
    assert_eq!(status, 409);
    assert_eq!(error["code"], "stale_interaction");
    // A malformed answer.
    let response = server
        .as_user(
            reqwest::Method::POST,
            &format!("/assistant/sessions/{session_id}/interactions/gone"),
            "alice",
        )
        .json(&json!({ "approved": "true" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 422);
    // Nothing runs, so there is nothing to cancel.
    let cancel: Value = server
        .as_user(
            reqwest::Method::POST,
            &format!("/assistant/sessions/{session_id}/cancel"),
            "alice",
        )
        .json(&json!({ "message_id": "m-1" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cancel["status"], "idle");
    // A cancel names the turn it stops.
    let response = server
        .as_user(
            reqwest::Method::POST,
            &format!("/assistant/sessions/{session_id}/cancel"),
            "alice",
        )
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    let (status, error) = error_of(response).await;
    assert_eq!(status, 422);
    assert_eq!(error["code"], "invalid_request");
}

#[tokio::test]
async fn a_denial_for_a_reason_goes_on_in_its_turn_and_reads_back_with_it() {
    let server = Server::start(vec![
        sse(&[
            tool_call_parts(0, Some("c1"), Some("save_note"), r#"{"title":"Hello"}"#),
            finish_chunk_with_usage("tool_calls", 100, 5),
        ]),
        reply("Nothing saved, then."),
    ])
    .await;
    let frames = server
        .chat(
            "alice",
            json!({ "message": "save it" }),
            Some(json!({ "approved": false, "reason": "标题用中文" })),
        )
        .await;
    assert_eq!(frames.last().unwrap()["reason"], "stop");
    assert_eq!(server.saves.load(Ordering::SeqCst), 0);
    let resolved = frames
        .iter()
        .find(|frame| frame["type"] == "interaction_resolved")
        .expect("the denial");
    let denial = json!({ "approved": false, "reason": "标题用中文" });
    assert_eq!(resolved["answer"], denial);

    let session_id = frames[0]["session_id"].as_str().unwrap();
    let session: Value = server
        .as_user(
            reqwest::Method::GET,
            &format!("/assistant/sessions/{session_id}"),
            "alice",
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let part = &session["messages"][1]["parts"][1];
    assert_eq!(part["state"], "output_denied");
    assert_eq!(part["interactions"][0]["kind"], "approval");
    assert_eq!(part["interactions"][0]["answer"], denial);

    // A reason is never blank, goes with no approval, and counts towards the answer's limit.
    for refused in [
        json!({ "approved": false, "reason": " " }),
        json!({ "approved": true, "reason": "but in Chinese" }),
        json!({ "approved": false, "reason": "长".repeat(2_000) }),
    ] {
        let response = server
            .as_user(
                reqwest::Method::POST,
                &format!("/assistant/sessions/{session_id}/interactions/gone"),
                "alice",
            )
            .json(&refused)
            .send()
            .await
            .unwrap();
        let (status, error) = error_of(response).await;
        assert_eq!(status, 422, "{error}");
        assert_eq!(error["code"], "invalid_request");
    }
}

#[tokio::test]
async fn sessions_page_with_an_opaque_cursor() {
    let server = Server::start(vec![reply("1"), reply("2"), reply("3")]).await;
    for text in ["one", "two", "three"] {
        server.chat("alice", json!({ "message": text }), None).await;
    }
    let page: Value = server
        .as_user(reqwest::Method::GET, "/assistant/sessions?limit=2", "alice")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["sessions"].as_array().unwrap().len(), 2);
    let cursor = page["next_cursor"].as_str().unwrap();
    let rest: Value = server
        .as_user(
            reqwest::Method::GET,
            &format!("/assistant/sessions?limit=2&cursor={cursor}"),
            "alice",
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rest["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(rest["next_cursor"], Value::Null);
    let response = server
        .as_user(
            reqwest::Method::GET,
            "/assistant/sessions?cursor=%%%",
            "alice",
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 422);
}

#[tokio::test]
async fn the_admin_side_configures_providers_and_memory() {
    let server = Server::start(Vec::new()).await;
    let config: Value = server
        .http
        .get(server.url("/admin/config"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(config["enabled"], true);
    assert_eq!(config["active"], "deepseek");
    assert_eq!(config["configs"]["deepseek"]["has_api_key"], true);
    assert!(config["configs"]["deepseek"].get("api_key").is_none());
    assert!(
        config["configs"]["deepseek"]["profile"]["window"]
            .as_u64()
            .unwrap()
            > 0
    );

    let response = server
        .http
        .put(server.url("/admin/config/state"))
        .json(&json!({ "active": "no-such-provider" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 422);

    let created = server
        .http
        .post(server.url("/admin/memories"))
        .json(&json!({ "scope": "platform", "kind": "preference", "content": "Metric units." }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), 201);
    let entry: Value = created.json().await.unwrap();
    let edited: Value = server
        .http
        .put(server.url(&format!(
            "/admin/memories/{}",
            entry["id"].as_str().unwrap()
        )))
        .json(&json!({ "kind": "fact", "content": "Metric units only.", "disabled": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(edited["disabled"], true);
    let listed: Value = server
        .http
        .get(server.url("/admin/memories?scope=platform"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["memories"].as_array().unwrap().len(), 1);
    let response = server
        .http
        .put(server.url("/admin/memory/policy"))
        .json(&json!({ "enabled": true, "platform_cap": 0, "scoped_cap": 10, "entry_max_chars": 500, "inject_budget_bytes": 4096 }))
        .send()
        .await
        .unwrap();
    let (status, error) = error_of(response).await;
    assert_eq!(status, 422);
    assert_eq!(error["code"], "invalid_request");
}

#[tokio::test]
async fn users_choose_among_the_models_an_operator_offers() {
    let server = Server::start(vec![reply("Fast.")]).await;
    let offer = |models: Value| {
        server
            .http
            .put(server.url("/admin/config/offered"))
            .json(&json!({ "models": models }))
            .send()
    };
    let (status, error) = error_of(
        offer(json!([{ "provider": "anthropic", "model": "claude-fable-5-1" }]))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 422, "a provider nobody configured");
    assert_eq!(error["code"], "invalid_request");
    let response = offer(json!([{ "provider": "deepseek", "model": "x", "labels": "typo" }]))
        .await
        .unwrap();
    assert_eq!(response.status(), 422, "an unknown field");
    let config: Value = offer(json!([
        { "provider": "deepseek", "model": "deepseek-v4-flash", "label": "Fast" }
    ]))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(config["offered"][0]["id"], "deepseek/deepseek-v4-flash");
    assert_eq!(config["offered"][0]["label"], "Fast");

    let status: Value = server
        .as_user(reqwest::Method::GET, "/assistant/status", "alice")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["default_model"], "deepseek/deepseek-v4-pro");
    assert_eq!(status["models"][1]["id"], "deepseek/deepseek-v4-flash");
    assert_eq!(status["models"][1]["label"], "Fast");

    // A model nobody offers is refused before the turn exists.
    let response = server
        .as_user(reqwest::Method::POST, "/assistant/chat", "alice")
        .json(&json!({ "message": "hi", "model": "deepseek/deepseek-v4-ultra" }))
        .send()
        .await
        .unwrap();
    let (status, error) = error_of(response).await;
    assert_eq!(status, 409);
    assert_eq!(error["code"], "model_unavailable");

    let frames = server
        .chat(
            "alice",
            json!({ "message": "hi", "model": "deepseek/deepseek-v4-flash" }),
            None,
        )
        .await;
    assert_eq!(frames.last().unwrap()["reason"], "stop");
    let session_id = frames[0]["session_id"].as_str().unwrap();
    let detail: Value = server
        .as_user(
            reqwest::Method::GET,
            &format!("/assistant/sessions/{session_id}"),
            "alice",
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["model"], "deepseek/deepseek-v4-flash");

    // A compaction names its model in an optional JSON body.
    let compact = format!("/assistant/sessions/{session_id}/compact");
    let response = server
        .as_user(reqwest::Method::POST, &compact, "alice")
        .json(&json!({ "model": "deepseek/nowhere" }))
        .send()
        .await
        .unwrap();
    let (status, error) = error_of(response).await;
    assert_eq!(status, 409);
    assert_eq!(error["code"], "model_unavailable");
    let response = server
        .as_user(reqwest::Method::POST, &compact, "alice")
        .header("content-type", "text/plain")
        .body("deepseek/deepseek-v4-flash")
        .send()
        .await
        .unwrap();
    let (status, error) = error_of(response).await;
    assert_eq!(status, 415, "a body must be JSON");
    assert_eq!(error["code"], "unsupported_media_type");
}

#[tokio::test]
async fn a_shutdown_ends_a_turn_parked_on_a_card_before_the_connections_drain() {
    let (_provider, config) = start_mock(vec![sse(&[
        tool_call_parts(0, Some("c1"), Some("save_note"), r#"{"title":"Hello"}"#),
        finish_chunk_with_usage("tool_calls", 100, 5),
    ])])
    .await;
    let saves = Arc::new(AtomicUsize::new(0));
    let assistant = Assistant::builder(NotesHost(saves.clone()))
        .sessions(InMemorySessionStore::new())
        .providers(InMemoryProviderStore::new())
        .memories(InMemoryMemoryStore::new())
        .env_bootstrap(Some(config))
        .build();
    let app = Router::new().nest(
        "/assistant",
        drawboy_axum::chat_router(assistant.clone())
            .layer(axum::Extension(Principal::new("alice"))),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // The documented order: the runtime shuts down inside the signal, before the drain.
    let (signal, stop) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = stop.await;
                assistant.shutdown(std::time::Duration::from_secs(10)).await;
            })
            .await
            .unwrap();
    });
    let response = reqwest::Client::new()
        .post(format!("{base}/assistant/chat"))
        .json(&json!({ "message": "save it" }))
        .send()
        .await
        .unwrap();
    let mut body = response.bytes_stream();
    let mut seen = String::new();
    while !seen.contains("interaction_request") {
        let chunk = body
            .next()
            .await
            .expect("the turn parks on its card")
            .unwrap();
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    signal.send(()).unwrap();
    let rest = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut rest = String::new();
        while let Some(chunk) = body.next().await {
            rest.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        }
        rest
    })
    .await
    .expect("the parked turn ends with the shutdown");
    assert!(rest.contains(r#""reason":"shutdown""#), "{rest}");
    assert!(rest.contains(r#""type":"finish""#), "{rest}");
    tokio::time::timeout(std::time::Duration::from_secs(10), server)
        .await
        .expect("the connections drain")
        .unwrap();
    assert_eq!(
        saves.load(Ordering::SeqCst),
        0,
        "the unapproved tool never ran"
    );
}
