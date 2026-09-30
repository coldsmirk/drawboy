//! Golden REST fixtures: real responses of the chat and admin routers (PROTOCOL.md §7), recorded
//! over HTTP into `protocol/fixtures/rest/`. The TypeScript client's tests replay them through
//! its transport, so a renamed or reshaped field fails there — the REST half of the contract,
//! pinned like the stream half. Minted ids and clock readings are normalized for byte-stable
//! files; run with `UPDATE_PROTOCOL_FIXTURES=1` to rewrite after a deliberate change.

use std::collections::HashMap;
use std::path::PathBuf;

use axum::Router;
use drawboy::mock::{
    completion, finish_chunk_with_usage, sse, start_mock, text_chunk, tool_call_parts,
};
use drawboy::{CompactionPolicy, Tool, ToolContext, ToolEffect, ToolSet, TurnPolicy, async_trait};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::{Assistant, Host, MemoryTools, Principal, TurnContext};
use futures::StreamExt;
use serde_json::{Value, json};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol/fixtures/rest")
}

fn check_or_update(name: &str, value: &Value) {
    let path = fixtures_dir().join(name);
    let rendered = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    if std::env::var_os("UPDATE_PROTOCOL_FIXTURES").is_some() {
        std::fs::create_dir_all(fixtures_dir()).unwrap();
        std::fs::write(&path, rendered).unwrap();
        return;
    }
    let stored = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("fixture {name} missing ({error}); run with UPDATE_PROTOCOL_FIXTURES=1 to create it")
    });
    let stored: Value = serde_json::from_str(&stored).expect("fixture parses");
    assert_eq!(
        &stored, value,
        "fixture {name} drifted from the implementation; if the change is deliberate, rerun \
         with UPDATE_PROTOCOL_FIXTURES=1 and update PROTOCOL.md"
    );
}

/// Replace what differs between runs — minted ids, clock readings, latencies — with stable
/// values: each distinct minted string by its first-appearance name.
struct Stabilizer {
    names: HashMap<String, String>,
    counts: HashMap<&'static str, usize>,
}

impl Stabilizer {
    fn new() -> Self {
        Self {
            names: HashMap::new(),
            counts: HashMap::new(),
        }
    }

    fn name(&mut self, raw: &str, kind: &'static str) -> String {
        if let Some(name) = self.names.get(raw) {
            return name.clone();
        }
        let count = self.counts.entry(kind).or_default();
        *count += 1;
        let name = format!("{kind}_{count}");
        self.names.insert(raw.to_owned(), name.clone());
        name
    }

    fn stabilize(&mut self, value: &mut Value) {
        match value {
            Value::Object(fields) => {
                for (key, field) in fields.iter_mut() {
                    match (key.as_str(), &*field) {
                        ("created_at" | "updated_at", Value::String(_)) => {
                            *field = json!("2026-09-26T08:00:00Z");
                        }
                        ("latency_ms", Value::Number(_)) => *field = json!(12),
                        // The mock provider's ephemeral port.
                        ("base_url", Value::String(url))
                            if url.starts_with("http://127.0.0.1:") =>
                        {
                            *field = json!("http://127.0.0.1:8930");
                        }
                        _ => self.stabilize(field),
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| self.stabilize(item)),
            Value::String(text) => {
                let minted = if text.starts_with("call_") && text.len() == 37 {
                    Some("call")
                } else if uuid::Uuid::parse_str(text).is_ok() {
                    Some("id")
                } else {
                    None
                };
                if let Some(kind) = minted {
                    *text = self.name(text, kind);
                }
            }
            _ => {}
        }
    }
}

struct SaveNote;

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

    async fn call(&self, input: Value, _context: &ToolContext) -> Value {
        json!({ "saved": true, "title": input["title"] })
    }
}

struct NotesHost;

impl Host for NotesHost {
    fn system_prompt(&self) -> &str {
        "You take notes."
    }

    fn tools(&self, _turn: &TurnContext, _memory: &MemoryTools) -> ToolSet {
        ToolSet::new().tool_requiring_approval(SaveNote)
    }

    fn turn_policy(&self) -> TurnPolicy {
        // Folds keep only the latest round, so the short recorded session has something to fold.
        TurnPolicy {
            compaction: CompactionPolicy {
                keep_recent_tokens: 10,
                ..CompactionPolicy::default()
            },
            ..TurnPolicy::default()
        }
    }
}

/// Read one SSE chat response to its end, answering every card with `answer`; returns the
/// answer endpoint's response body.
async fn converse(
    http: &reqwest::Client,
    base: &str,
    body: Value,
    answer: Option<Value>,
) -> Option<Value> {
    let response = http
        .post(format!("{base}/assistant/chat"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut answered = None;
    while let Some(chunk) = stream.next().await {
        buffer.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        while let Some(end) = buffer.find("\n\n") {
            let event: String = buffer.drain(..end + 2).collect();
            let Some(data) = event.lines().find_map(|line| line.strip_prefix("data: ")) else {
                continue;
            };
            let frame: Value = serde_json::from_str(data).unwrap();
            if frame["type"] == "interaction_request"
                && let Some(answer) = &answer
            {
                let url = format!(
                    "{base}/assistant/sessions/{}/interactions/{}",
                    body["session_id"].as_str().unwrap(),
                    frame["id"].as_str().unwrap()
                );
                let reply = http.post(url).json(answer).send().await.unwrap();
                answered = Some(reply.json().await.unwrap());
            }
        }
    }
    answered
}

#[tokio::test]
async fn the_rest_surface_is_pinned() {
    let (_provider, config) = start_mock(vec![
        sse(&[
            tool_call_parts(0, Some("c1"), Some("save_note"), r#"{"title":"Hello"}"#),
            finish_chunk_with_usage("tool_calls", 1_000, 10),
        ]),
        sse(&[
            text_chunk("Saved **Hello**."),
            finish_chunk_with_usage("stop", 1_200, 6),
        ]),
        sse(&[
            text_chunk("Notes keep what matters close at hand: a title, a line, a date."),
            finish_chunk_with_usage("stop", 1_400, 20),
        ]),
        completion("The user saved a note titled Hello, then asked for a long answer."),
    ])
    .await;
    let assistant = Assistant::builder(NotesHost)
        .sessions(InMemorySessionStore::new())
        .providers(InMemoryProviderStore::new())
        .memories(InMemoryMemoryStore::new())
        .env_bootstrap(Some(config))
        .build();
    let app = Router::new()
        .nest(
            "/assistant",
            drawboy_axum::chat_router(assistant.clone())
                .layer(axum::Extension(Principal::new("alice"))),
        )
        .nest("/admin", drawboy_axum::admin_router(assistant));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let base = format!("http://{address}");
    let http = reqwest::Client::new();
    let get = |path: String| {
        let http = http.clone();
        async move {
            let response = http.get(path).send().await.unwrap();
            (
                response.status().as_u16(),
                response.json::<Value>().await.unwrap(),
            )
        }
    };
    let mut stabilizer = Stabilizer::new();
    let mut record = |name: &str, mut value: Value| {
        stabilizer.stabilize(&mut value);
        check_or_update(name, &value);
    };

    let answer = converse(
        &http,
        &base,
        json!({ "session_id": "session-1", "message_id": "message-1", "message": "Save a note called Hello" }),
        Some(json!({ "approved": true })),
    )
    .await
    .expect("the card was answered");
    record("answer.json", answer);
    // The operator offers a second model; the next turn runs on it.
    let offered = http
        .put(format!("{base}/admin/config/offered"))
        .json(&json!({ "models": [{ "provider": "deepseek", "model": "deepseek-v4-flash", "label": "Flash" }] }))
        .send()
        .await
        .unwrap();
    assert_eq!(offered.status(), 200);
    converse(
        &http,
        &base,
        json!({
            "session_id": "session-1",
            "message_id": "message-2",
            "message": "Now write at length",
            "model": "deepseek/deepseek-v4-flash"
        }),
        None,
    )
    .await;

    let (_, status) = get(format!("{base}/assistant/status")).await;
    record("status.json", status);
    let (_, list) = get(format!("{base}/assistant/sessions")).await;
    record("sessions.json", list);
    let (_, detail) = get(format!("{base}/assistant/sessions/session-1")).await;
    record("session.json", detail);
    let (_, turn) = get(format!("{base}/assistant/sessions/session-1?since=4")).await;
    record("session_since.json", turn);
    // A send that got no answer looks its message up: another message followed it, yet the
    // record still names it.
    let (status, message) = get(format!(
        "{base}/assistant/sessions/session-1/messages/message-1"
    ))
    .await;
    assert_eq!(status, 200);
    record("message.json", message);
    let (status, _) = get(format!(
        "{base}/assistant/sessions/session-1/messages/never-sent"
    ))
    .await;
    assert_eq!(status, 404);
    let compaction: Value = http
        .post(format!("{base}/assistant/sessions/session-1/compact"))
        .json(&json!({ "model": "deepseek/deepseek-v4-flash" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(compaction["compacted"], true, "{compaction}");
    record("compaction.json", compaction);
    let cancel: Value = http
        .post(format!("{base}/assistant/sessions/session-1/cancel"))
        .json(&json!({ "message_id": "message-2" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    record("cancel.json", cancel);
    let (status, missing) = get(format!("{base}/assistant/sessions/nowhere")).await;
    assert_eq!(status, 404);
    record("error.json", missing);

    let (_, config) = get(format!("{base}/admin/config")).await;
    record("config.json", config);
    let created: Value = http
        .post(format!("{base}/admin/memories"))
        .json(&json!({ "scope": "platform", "kind": "preference", "content": "Prefers metric units." }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    record("memory.json", created);
    let (_, memories) = get(format!("{base}/admin/memories")).await;
    record("memories.json", memories);
    let (_, policy) = get(format!("{base}/admin/memory/policy")).await;
    record("memory_policy.json", policy);
}
