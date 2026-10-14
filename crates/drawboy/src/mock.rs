//! A scripted, in-process OpenAI-compatible mock provider: real HTTP, real SSE bytes, rig's real
//! client and decoder — only the model is fake.
//!
//! It speaks the chat-completions dialect of the DeepSeek client, so the whole transport path is
//! exercised. Two ways to drive it:
//!
//! - **A script** ([`start_mock`]): each `POST /chat/completions` pops the next
//!   [`ScriptedResponse`]; request bodies are captured for assertions — the core's end-to-end
//!   harness.
//! - **A director** ([`start_director`]): a stateless function from the request body to its
//!   response — an offline dev provider for example hosts and the playground.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::AssistantConfig;
use crate::model::ModelSettings;
use crate::provider::ProviderKind;

/// Verify `value` against the golden protocol fixture at `path` — or, with
/// `UPDATE_PROTOCOL_FIXTURES` set, record it there. A recording sorts every object's keys, so the
/// file is byte-stable whichever map serde_json was built with: a dependency that turns on its
/// `preserve_order` feature would otherwise reorder every fixture by field declaration.
pub fn check_fixture(path: &Path, value: &Value) {
    let name = path.display();
    if std::env::var_os("UPDATE_PROTOCOL_FIXTURES").is_some() {
        let rendered = format!(
            "{}\n",
            serde_json::to_string_pretty(&sorted(value)).unwrap()
        );
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, rendered).unwrap();
        return;
    }
    let stored = std::fs::read_to_string(path).unwrap_or_else(|error| {
        panic!("fixture {name} missing ({error}); run with UPDATE_PROTOCOL_FIXTURES=1 to create it")
    });
    let stored: Value = serde_json::from_str(&stored).expect("fixture parses");
    assert_eq!(
        &stored, value,
        "fixture {name} drifted from the implementation; if the protocol change is deliberate, \
         rerun with UPDATE_PROTOCOL_FIXTURES=1 and update PROTOCOL.md"
    );
}

/// `value` with every object's keys in sorted order.
fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.clone(), sorted(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// The model id the mock serves (a real catalog id, so its profile resolves like production).
pub const MOCK_MODEL: &str = "deepseek-v4-pro";

/// One canned `POST /chat/completions` answer.
#[derive(Clone, Debug)]
pub enum ScriptedResponse {
    /// A complete SSE body (build one with [`sse`]).
    Sse(String),
    /// A complete non-streaming completion body (build one with [`completion`]).
    Completion(Value),
    /// An HTTP error with a JSON body and, optionally, a `Retry-After` (seconds).
    Error {
        status: StatusCode,
        body: Value,
        retry_after: Option<u64>,
    },
    /// Never responds — the first-token wait, held open forever.
    Hang,
}

impl ScriptedResponse {
    /// An HTTP error with a JSON body.
    pub fn error(status: StatusCode, body: Value) -> Self {
        Self::Error {
            status,
            body,
            retry_after: None,
        }
    }

    fn into_response(self) -> Response {
        match self {
            ScriptedResponse::Sse(body) => {
                ([("content-type", "text/event-stream")], body).into_response()
            }
            ScriptedResponse::Completion(body) => Json(body).into_response(),
            ScriptedResponse::Error {
                status,
                body,
                retry_after,
            } => {
                let mut response = (status, Json(body)).into_response();
                if let Some(seconds) = retry_after {
                    response.headers_mut().insert(
                        HeaderName::from_static("retry-after"),
                        HeaderValue::from(seconds),
                    );
                }
                response
            }
            ScriptedResponse::Hang => unreachable!("a hung response is never built"),
        }
    }
}

/// One scripted provider handle: inspect [`Self::calls`] / [`Self::requests`], or
/// [`Self::push`] more responses while running.
#[derive(Clone)]
pub struct MockProvider {
    responses: Arc<Mutex<Vec<ScriptedResponse>>>,
    calls: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl MockProvider {
    /// How many completion requests have arrived.
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// The captured request bodies, in arrival order.
    pub async fn requests(&self) -> Vec<Value> {
        self.requests.lock().await.clone()
    }

    /// Append more scripted responses.
    pub async fn push(&self, response: ScriptedResponse) {
        self.responses.lock().await.push(response);
    }
}

async fn scripted_handler(
    State(provider): State<MockProvider>,
    Json(body): Json<Value>,
) -> Response {
    provider.requests.lock().await.push(body);
    provider.calls.fetch_add(1, Ordering::SeqCst);
    let next = {
        let mut responses = provider.responses.lock().await;
        if responses.is_empty() {
            return (StatusCode::INTERNAL_SERVER_ERROR, "script exhausted").into_response();
        }
        responses.remove(0)
    };
    match next {
        ScriptedResponse::Hang => std::future::pending().await,
        response => response.into_response(),
    }
}

/// A configuration aimed at a mock listening on `address` (the DeepSeek client, whose dialect the
/// mock speaks).
pub fn mock_config(address: SocketAddr) -> AssistantConfig {
    AssistantConfig::resolve(
        ProviderKind::Deepseek,
        "mock-key",
        MOCK_MODEL,
        Some(format!("http://{address}")),
        ModelSettings::default(),
    )
}

async fn serve(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock provider binds an ephemeral port");
    let address = listener
        .local_addr()
        .expect("a bound listener has an address");
    tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("the mock provider serves until the process ends");
    });
    address
}

/// Boot a scripted mock on an ephemeral port; returns the handle and a configuration aimed at it.
pub async fn start_mock(responses: Vec<ScriptedResponse>) -> (MockProvider, AssistantConfig) {
    let provider = MockProvider {
        responses: Arc::new(Mutex::new(responses)),
        calls: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/chat/completions", post(scripted_handler))
        .with_state(provider.clone());
    let address = serve(app).await;
    (provider, mock_config(address))
}

/// Boot a directed mock: `director` answers every request from its body alone (a streaming
/// request carries `"stream": true`; the summarizer's does not). Returns a configuration aimed
/// at it.
pub async fn start_director<F>(director: F) -> AssistantConfig
where
    F: Fn(&Value) -> ScriptedResponse + Send + Sync + 'static,
{
    let director: Arc<dyn Fn(&Value) -> ScriptedResponse + Send + Sync> = Arc::new(director);
    let app = Router::new().route(
        "/chat/completions",
        post(move |Json(body): Json<Value>| {
            let director = director.clone();
            async move {
                match director(&body) {
                    ScriptedResponse::Hang => std::future::pending().await,
                    response => response.into_response(),
                }
            }
        }),
    );
    mock_config(serve(app).await)
}

/// Build one SSE response body from chat-completion chunks, closed with `[DONE]`.
pub fn sse(chunks: &[Value]) -> ScriptedResponse {
    ScriptedResponse::Sse(sse_body(chunks))
}

/// The raw SSE body for `chunks` (for a director that assembles its own response).
pub fn sse_body(chunks: &[Value]) -> String {
    let mut body: String = chunks
        .iter()
        .map(|chunk| format!("data: {chunk}\n\n"))
        .collect();
    body.push_str("data: [DONE]\n\n");
    body
}

fn chunk(delta: Value, finish_reason: Option<&str>) -> Value {
    json!({
        "id": "c1", "object": "chat.completion.chunk", "created": 1, "model": MOCK_MODEL,
        "choices": [{ "index": 0, "delta": delta, "finish_reason": finish_reason }],
    })
}

/// A reply-text delta chunk.
pub fn text_chunk(content: &str) -> Value {
    chunk(json!({ "role": "assistant", "content": content }), None)
}

/// A `reasoning_content` delta chunk.
pub fn reasoning_chunk(reasoning: &str) -> Value {
    chunk(
        json!({ "role": "assistant", "reasoning_content": reasoning }),
        None,
    )
}

/// A complete tool call in one chunk: the call id, name, and whole argument string.
pub fn tool_call_chunk(name: &str, call_id: &str, arguments: &str) -> Value {
    tool_call_parts(0, Some(call_id), Some(name), arguments)
}

/// One fragment of a streamed tool call at `index`: the first fragment carries the id and name,
/// later ones only more argument text.
pub fn tool_call_parts(
    index: u32,
    call_id: Option<&str>,
    name: Option<&str>,
    arguments: &str,
) -> Value {
    let mut call = json!({ "index": index, "function": { "arguments": arguments } });
    if let Some(call_id) = call_id {
        call["id"] = json!(call_id);
        call["type"] = json!("function");
    }
    if let Some(name) = name {
        call["function"]["name"] = json!(name);
    }
    chunk(json!({ "role": "assistant", "tool_calls": [call] }), None)
}

/// A finish chunk (`finish_reason`: `stop`, `tool_calls`, or `length`).
pub fn finish_chunk(reason: &str) -> Value {
    chunk(json!({}), Some(reason))
}

/// A finish chunk that also carries usage, the cache split included as DeepSeek reports it.
pub fn finish_chunk_with_usage(reason: &str, prompt: u64, completion: u64) -> Value {
    finish_chunk_with_cached_usage(reason, prompt, 0, completion)
}

/// A finish chunk with usage, `cached` of the prompt tokens read from the provider's cache.
pub fn finish_chunk_with_cached_usage(
    reason: &str,
    prompt: u64,
    cached: u64,
    completion: u64,
) -> Value {
    let mut value = finish_chunk(reason);
    value["usage"] = json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
        "prompt_cache_hit_tokens": cached,
        "prompt_cache_miss_tokens": prompt - cached,
        "prompt_tokens_details": { "cached_tokens": cached },
    });
    value
}

/// A non-streaming completion answering with `text`.
pub fn completion(text: &str) -> ScriptedResponse {
    ScriptedResponse::Completion(completion_body(text, "stop"))
}

/// A non-streaming completion body.
pub fn completion_body(text: &str, finish_reason: &str) -> Value {
    json!({
        "id": "c1", "object": "chat.completion", "created": 1, "model": MOCK_MODEL,
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": text },
            "finish_reason": finish_reason,
        }],
        "usage": {
            "prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120,
            "prompt_cache_hit_tokens": 0, "prompt_cache_miss_tokens": 100,
        },
    })
}
