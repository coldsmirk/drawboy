//! A scripted, in-process OpenAI-compatible mock provider: real HTTP, real SSE bytes, rig's
//! real client and decoder — only the model is fake.
//!
//! Each `POST /chat/completions` pops the next [`ScriptedResponse`]; request bodies are captured
//! for assertions. It speaks the chat-completions dialect the DeepSeek client consumes, so the
//! whole rig decode path is exercised. Double duty by design: the core's own e2e harness
//! (`tests/agent_loop.rs`), and an offline dev provider for example hosts — a dev provider you
//! can script beats a canned-response fork of it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::AssistantConfig;
use crate::provider::ProviderKind;

/// One scripted provider handle: inspect [`Self::calls`] / [`Self::requests`], or
/// [`Self::push`] more responses while running.
#[derive(Clone)]
pub struct MockProvider {
    responses: Arc<Mutex<Vec<ScriptedResponse>>>,
    calls: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<Value>>>,
}

/// One canned `POST /chat/completions` answer.
pub enum ScriptedResponse {
    /// A complete SSE body (use [`sse`] to build one from chunks).
    Sse(String),
    /// An HTTP error with a JSON body.
    Error(StatusCode, Value),
    /// Never responds — the first-token wait, held open forever.
    Hang,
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

    /// Append more scripted responses (a long-lived dev provider replenishes its script).
    pub async fn push(&self, response: ScriptedResponse) {
        self.responses.lock().await.push(response);
    }
}

async fn completions_handler(
    State(provider): State<MockProvider>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    provider.requests.lock().await.push(body);
    provider.calls.fetch_add(1, Ordering::SeqCst);
    let mut responses = provider.responses.lock().await;
    if responses.is_empty() {
        return (StatusCode::INTERNAL_SERVER_ERROR, "script exhausted").into_response();
    }
    match responses.remove(0) {
        ScriptedResponse::Sse(body) => {
            ([("content-type", "text/event-stream")], body).into_response()
        }
        ScriptedResponse::Error(status, body) => (status, Json(body)).into_response(),
        ScriptedResponse::Hang => {
            drop(responses);
            std::future::pending::<()>().await;
            unreachable!("a hung response never resolves")
        }
    }
}

/// Boot the mock on an ephemeral port; returns the provider handle and an [`AssistantConfig`]
/// aimed at it (the DeepSeek client, whose dialect the mock speaks).
pub async fn start_mock(responses: Vec<ScriptedResponse>) -> (MockProvider, AssistantConfig) {
    let provider = MockProvider {
        responses: Arc::new(Mutex::new(responses)),
        calls: Arc::new(AtomicUsize::new(0)),
        requests: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .route("/chat/completions", post(completions_handler))
        .with_state(provider.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let config = AssistantConfig {
        kind: ProviderKind::Deepseek,
        api_key: "test-key".into(),
        model: "deepseek-v4-pro".into(),
        base_url: Some(format!("http://{address}")),
        context_window: None,
        declared_vision: false,
    };
    (provider, config)
}

/// Build one SSE response body from chat-completion chunks, closed with `[DONE]`.
pub fn sse(chunks: &[Value]) -> ScriptedResponse {
    let mut body: String = chunks
        .iter()
        .map(|chunk| format!("data: {chunk}\n\n"))
        .collect();
    body.push_str("data: [DONE]\n\n");
    ScriptedResponse::Sse(body)
}

/// A body-text delta chunk.
pub fn text_chunk(content: &str) -> Value {
    json!({
        "id": "c1", "object": "chat.completion.chunk", "created": 1, "model": "m",
        "choices": [{ "index": 0, "delta": { "role": "assistant", "content": content }, "finish_reason": null }],
    })
}

/// A `reasoning_content` delta chunk (the standard reasoning field).
pub fn reasoning_chunk(reasoning: &str) -> Value {
    json!({
        "id": "c1", "object": "chat.completion.chunk", "created": 1, "model": "m",
        "choices": [{ "index": 0, "delta": { "role": "assistant", "reasoning_content": reasoning }, "finish_reason": null }],
    })
}

/// A tool-call chunk with explicit call id and raw argument string.
pub fn tool_call_chunk(name: &str, call_id: &str, arguments: &str) -> Value {
    json!({
        "id": "c1", "object": "chat.completion.chunk", "created": 1, "model": "m",
        "choices": [{ "index": 0, "delta": { "role": "assistant", "tool_calls": [{
            "index": 0, "id": call_id, "type": "function",
            "function": { "name": name, "arguments": arguments },
        }] }, "finish_reason": null }],
    })
}

/// A finish chunk (`finish_reason: "stop" | "tool_calls"`).
pub fn finish_chunk(reason: &str) -> Value {
    json!({
        "id": "c1", "object": "chat.completion.chunk", "created": 1, "model": "m",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }],
    })
}

/// A finish chunk that also carries the provider's usage accounting (the OpenAI-compatible
/// dialect reports usage on a trailing chunk when `stream_options.include_usage` is set). The
/// cache-split fields are mandatory in the DeepSeek dialect — omitting them fails the whole
/// chunk parse and the usage silently vanishes.
pub fn finish_chunk_with_usage(reason: &str, prompt: u64, completion: u64) -> Value {
    json!({
        "id": "c1", "object": "chat.completion.chunk", "created": 1, "model": "m",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }],
        "usage": {
            "prompt_tokens": prompt,
            "completion_tokens": completion,
            "total_tokens": prompt + completion,
            "prompt_cache_hit_tokens": 0,
            "prompt_cache_miss_tokens": prompt,
        },
    })
}
