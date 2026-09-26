//! The provider transport: rig-core as the pipe to a model — one streaming completion per round.
//!
//! drawboy owns everything around the pipe (the tool loop, the transcript, replay, retries);
//! this module owns the pipe itself. It builds a provider's client once per configuration
//! (sharing the host's HTTP connection pool), shapes each request's parameters from the model's
//! frozen [`ModelProfile`], maps rig's stream items onto drawboy's [`RoundEvent`]s, normalizes
//! token usage across providers, and classifies every failure into a [`ProviderFailure`].

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::future::BoxFuture;
use rig::client::{CompletionClient, Nothing};
use rig::completion::{
    CompletionError, CompletionModel, CompletionRequest, CompletionResponse, FinishReason,
    ToolDefinition, Usage,
};
use rig::message::{AssistantContent as RigContent, Message, Reasoning, ReasoningContent};
use rig::providers::{anthropic, deepseek, minimax, ollama, openai, zai};
use rig::streaming::{StreamedAssistantContent, StreamingCompletionResponse, ToolCallDeltaContent};
use serde_json::{Map, Value, json};

use crate::config::{AssistantConfig, ReasoningEffort};
use crate::failure::{FailureClass, ProviderFailure};
use crate::model::{ModelProfile, ThinkingControl};
use crate::provider::ProviderKind;
use crate::think::strip_think;
use crate::transcript::{ProviderCallIds, ReasoningBlock, ReasoningPiece};
use crate::usage::TokenUsage;

/// Sampling temperature where the model accepts one — steadier for tool and configuration work.
const CHAT_TEMPERATURE: f64 = 0.3;

/// Tokens kept free between a request's prompt and its output cap: the local prompt estimate is
/// approximate, and a request that lands exactly on the window edge is refused.
const CONTEXT_SAFETY_TOKENS: u64 = 1_024;

/// The smallest output cap worth sending; below it the context must fold first.
pub(crate) const MIN_OUTPUT_TOKENS: u64 = 1_024;

/// The longest detail string a failure keeps for logs.
const DETAIL_CHARS: usize = 600;

/// The smallest thinking budget Anthropic accepts.
const MIN_THINKING_BUDGET: u64 = 1_024;

/// Tokens budgeted thinking always leaves the answer (the budget must stay below the cap).
const MIN_ANSWER_TOKENS: u64 = 1_024;

/// A provider model with the provider's request/response types erased — what lets one
/// [`Transport`] hold any of rig's concrete completion models.
trait ErasedModel: Send + Sync {
    fn stream(
        &self,
        request: CompletionRequest,
    ) -> BoxFuture<'_, Result<StreamingCompletionResponse, CompletionError>>;
    fn complete(
        &self,
        request: CompletionRequest,
    ) -> BoxFuture<'_, Result<CompletionResponse, CompletionError>>;
}

impl<M: CompletionModel + 'static> ErasedModel for M {
    fn stream(
        &self,
        request: CompletionRequest,
    ) -> BoxFuture<'_, Result<StreamingCompletionResponse, CompletionError>> {
        Box::pin(CompletionModel::stream(self, request))
    }

    fn complete(
        &self,
        request: CompletionRequest,
    ) -> BoxFuture<'_, Result<CompletionResponse, CompletionError>> {
        Box::pin(CompletionModel::completion(self, request))
    }
}

/// One configured model, ready to serve requests. Built once per configuration and cheap to
/// clone: every clone shares the provider client and its connection pool.
#[derive(Clone)]
pub struct Transport {
    kind: ProviderKind,
    model_id: String,
    profile: ModelProfile,
    reasoning_effort: Option<ReasoningEffort>,
    model: Arc<dyn ErasedModel>,
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transport")
            .field("kind", &self.kind)
            .field("model_id", &self.model_id)
            .finish_non_exhaustive()
    }
}

impl Transport {
    /// Build the provider client for `config` on the shared `http` client (its pool, timeouts,
    /// and proxy settings serve every request).
    pub fn connect(
        config: &AssistantConfig,
        http: &reqwest::Client,
    ) -> Result<Self, ProviderFailure> {
        let key = config.api_key.clone();
        let base = config.base_url.as_deref();
        let refused = |error: rig::http_client::Error| {
            ProviderFailure::new(
                FailureClass::InvalidRequest,
                format!(
                    "the {} client could not be built: {error}",
                    config.kind.label()
                ),
            )
        };
        let model: Arc<dyn ErasedModel> = match config.kind {
            ProviderKind::Deepseek => {
                let mut builder = deepseek::Client::builder().api_key(key);
                if let Some(base) = base {
                    builder = builder.base_url(base);
                }
                let client = builder.http_client(http.clone()).build().map_err(refused)?;
                Arc::new(client.completion_model(&config.model))
            }
            ProviderKind::Openai => {
                let mut builder = openai::Client::builder().api_key(key);
                if let Some(base) = base {
                    builder = builder.base_url(base);
                }
                let client = builder.http_client(http.clone()).build().map_err(refused)?;
                Arc::new(client.completion_model(&config.model))
            }
            ProviderKind::Anthropic => {
                let mut builder = anthropic::Client::builder().api_key(key);
                if let Some(base) = base {
                    builder = builder.base_url(base);
                }
                let client = builder.http_client(http.clone()).build().map_err(refused)?;
                // Automatic prompt caching: one top-level `cache_control` lets the API place the
                // breakpoint on the growing conversation prefix, so each round reads the prefix
                // the previous round wrote.
                Arc::new(
                    client
                        .completion_model(&config.model)
                        .with_automatic_caching(),
                )
            }
            ProviderKind::Minimax => {
                let mut builder = minimax::Client::builder().api_key(key);
                if let Some(base) = base {
                    builder = builder.base_url(base);
                }
                let client = builder.http_client(http.clone()).build().map_err(refused)?;
                Arc::new(client.completion_model(&config.model))
            }
            ProviderKind::Zai => {
                let mut builder = zai::Client::builder().api_key(key);
                if let Some(base) = base {
                    builder = builder.base_url(base);
                }
                let client = builder.http_client(http.clone()).build().map_err(refused)?;
                Arc::new(client.completion_model(&config.model))
            }
            ProviderKind::Ollama => {
                let client = if key.trim().is_empty() {
                    let mut builder = ollama::Client::builder().api_key(Nothing);
                    if let Some(base) = base {
                        builder = builder.base_url(base);
                    }
                    builder.http_client(http.clone()).build()
                } else {
                    let mut builder = ollama::Client::builder().api_key(key.as_str());
                    if let Some(base) = base {
                        builder = builder.base_url(base);
                    }
                    builder.http_client(http.clone()).build()
                }
                .map_err(refused)?;
                Arc::new(client.completion_model(&config.model))
            }
        };
        Ok(Self {
            kind: config.kind,
            model_id: config.model.clone(),
            profile: config.profile.clone(),
            reasoning_effort: config.reasoning_effort(),
            model,
        })
    }

    /// A transport over an arbitrary rig model — the engine's test seam.
    #[cfg(test)]
    pub(crate) fn from_model(
        kind: ProviderKind,
        model_id: &str,
        profile: ModelProfile,
        model: impl CompletionModel + 'static,
    ) -> Self {
        Self {
            kind,
            model_id: model_id.to_owned(),
            profile,
            reasoning_effort: None,
            model: Arc::new(model),
        }
    }

    pub fn kind(&self) -> ProviderKind {
        self.kind
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn profile(&self) -> &ModelProfile {
        &self.profile
    }

    /// The request for one round: `messages` and `tools` with every parameter the model takes,
    /// the prompt estimated at `prompt_tokens`. `cache_key` names the conversation for providers
    /// that route prompt caching by key (OpenAI) — a stable per-session value.
    pub(crate) fn round_request(
        &self,
        messages: Vec<Message>,
        tools: Vec<ToolDefinition>,
        prompt_tokens: u64,
        cache_key: &str,
    ) -> RoundRequest {
        let max_tokens = self.max_output_tokens(prompt_tokens);
        let thinking = self.thinking(max_tokens);
        let mut params = self.base_params();
        match self.kind {
            ProviderKind::Openai => {
                params.insert(
                    "prompt_cache_key".into(),
                    json!(cache_key.chars().take(64).collect::<String>()),
                );
                if self.profile.reasoning {
                    // The summary is what makes the reasoning visible; the effort, when the
                    // operator set one.
                    let mut reasoning = json!({ "summary": "auto" });
                    if let Some(effort) = self.reasoning_effort {
                        reasoning["effort"] = json!(effort.as_str());
                    }
                    params.insert("reasoning".into(), reasoning);
                }
            }
            ProviderKind::Anthropic => {
                // Summarized display: the reasoning streams as readable text (current models
                // omit it by default), and its signature still makes it replayable.
                match thinking {
                    Some(Thinking::Adaptive) => {
                        params.insert(
                            "thinking".into(),
                            json!({ "type": "adaptive", "display": "summarized" }),
                        );
                    }
                    Some(Thinking::Budget(budget)) => {
                        params.insert(
                            "thinking".into(),
                            json!({ "type": "enabled", "budget_tokens": budget, "display": "summarized" }),
                        );
                    }
                    None => {}
                }
                // Budgeted thinking spends the effort on its budget; elsewhere it is the
                // model's own effort control.
                if self.profile.thinking != Some(ThinkingControl::Budget)
                    && let Some(effort) = self.reasoning_effort
                {
                    params.insert("output_config".into(), json!({ "effort": effort.as_str() }));
                }
            }
            ProviderKind::Deepseek
            | ProviderKind::Minimax
            | ProviderKind::Zai
            | ProviderKind::Ollama => {}
        }
        RoundRequest {
            messages,
            // A model that cannot call tools refuses a request that offers them.
            tools: if self.profile.tool_call == Some(false) {
                Vec::new()
            } else {
                tools
            },
            max_tokens,
            // Thinking fixes the sampling temperature.
            temperature: thinking.is_none().then(|| self.temperature()).flatten(),
            additional_params: (!params.is_empty()).then_some(Value::Object(params)),
        }
    }

    /// The request for a summarization: no tools, an output cap of `max_tokens`, and as little
    /// thinking as the model allows — the memo, not the reasoning, is the product.
    pub(crate) fn summary_request(&self, messages: Vec<Message>, max_tokens: u64) -> RoundRequest {
        let mut params = self.base_params();
        let lightest = self.profile.effort_levels.first().copied();
        match self.kind {
            ProviderKind::Openai if self.profile.reasoning => {
                if let Some(effort) = lightest {
                    params.insert("reasoning".into(), json!({ "effort": effort.as_str() }));
                }
            }
            ProviderKind::Anthropic if self.profile.thinking != Some(ThinkingControl::Budget) => {
                if let Some(effort) = lightest {
                    params.insert("output_config".into(), json!({ "effort": effort.as_str() }));
                }
            }
            _ => {}
        }
        RoundRequest {
            messages,
            tools: Vec::new(),
            max_tokens: Some(max_tokens),
            temperature: self.temperature(),
            additional_params: (!params.is_empty()).then_some(Value::Object(params)),
        }
    }

    /// The parameters every request of this provider carries.
    fn base_params(&self) -> Map<String, Value> {
        let mut params = Map::new();
        if self.kind == ProviderKind::Openai {
            // drawboy replays the whole conversation on every request; nothing needs storing
            // server-side, and a stateless request keeps reasoning items self-contained.
            params.insert("store".into(), json!(false));
        }
        if self.kind.profile().needs_explicit_num_ctx {
            // Omitting it silently truncates the context to the daemon's default.
            params.insert("num_ctx".into(), json!(self.profile.window));
        }
        params
    }

    /// The sampling temperature to send, if any: the model's own verdict when the data has one,
    /// else the provider's default — and never for a reasoning model (they refuse it).
    fn temperature(&self) -> Option<f64> {
        let accepts = self
            .profile
            .accepts_temperature
            .unwrap_or(self.kind.sends_temperature() && !self.profile.reasoning);
        accepts.then_some(CHAT_TEMPERATURE)
    }

    /// How a round's request switches thinking on, if it does: adaptive thinking whenever the
    /// model takes it; budgeted thinking when the operator chose an effort and the output cap
    /// leaves room for a budget beneath the answer.
    fn thinking(&self, max_tokens: Option<u64>) -> Option<Thinking> {
        if self.kind != ProviderKind::Anthropic {
            return None;
        }
        match self.profile.thinking? {
            ThinkingControl::Adaptive => Some(Thinking::Adaptive),
            ThinkingControl::Budget => {
                let budget = thinking_budget(self.reasoning_effort?)
                    .min(max_tokens?.saturating_sub(MIN_ANSWER_TOKENS));
                (budget >= MIN_THINKING_BUDGET).then_some(Thinking::Budget(budget))
            }
        }
    }

    /// The output cap to send for a request whose prompt is estimated at `prompt_tokens`: the
    /// model's cap (or, where the provider requires one, its fallback), clamped to the window's
    /// remaining headroom. `None` leaves the provider's default: nothing requires a cap and none
    /// is needed to keep the request inside the window.
    fn max_output_tokens(&self, prompt_tokens: u64) -> Option<u64> {
        let provider = self.kind.profile();
        let headroom = u64::from(self.profile.window)
            .saturating_sub(prompt_tokens + CONTEXT_SAFETY_TOKENS)
            .max(MIN_OUTPUT_TOKENS);
        let cap = self
            .profile
            .max_output
            .or(provider
                .fallback_max_output
                .filter(|_| provider.requires_max_tokens))
            .map(u64::from)?;
        (provider.requires_max_tokens || headroom < cap).then(|| cap.min(headroom))
    }

    fn build(request: RoundRequest) -> Result<CompletionRequest, ProviderFailure> {
        let request = CompletionRequest {
            model: None,
            preamble: None,
            chat_history: request.messages,
            documents: Vec::new(),
            tools: request.tools,
            temperature: request.temperature,
            max_tokens: request.max_tokens,
            tool_choice: None,
            additional_params: request.additional_params,
            output_schema: None,
            // Never let rig's telemetry spans carry conversation content.
            record_telemetry_content: false,
        };
        request
            .validate_message_content()
            .map_err(|error| classify(&error))?;
        Ok(request)
    }

    /// Open one streaming round. Request-building failures (and, for some providers, the HTTP
    /// status) surface here; everything else arrives on the stream.
    pub(crate) async fn stream(
        &self,
        request: RoundRequest,
    ) -> Result<RoundStream, ProviderFailure> {
        let request = Self::build(request)?;
        let stream = self
            .model
            .stream(request)
            .await
            .map_err(|error| classify(&error))?;
        Ok(RoundStream {
            inner: stream,
            kind: self.kind,
        })
    }

    /// One non-streaming completion: the summarizer's and the connectivity probe's call.
    pub(crate) async fn complete(
        &self,
        request: RoundRequest,
    ) -> Result<Completion, ProviderFailure> {
        let request = Self::build(request)?;
        let response = self
            .model
            .complete(request)
            .await
            .map_err(|error| classify(&error))?;
        let text: String = response
            .choice
            .iter()
            .filter_map(|content| match content {
                RigContent::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect();
        let text = if self.kind.profile().inline_think {
            strip_think(&text)
        } else {
            text
        };
        Ok(Completion {
            text: text.trim().to_owned(),
            finish: response.finish_reason().map(RoundFinish::from),
            usage: normalize_usage(self.kind, &response.usage),
        })
    }

    /// One minimal, tool-free completion — a settings page's "test connection": success means
    /// the credentials, the endpoint, and the model id all work end to end.
    pub async fn test_connection(&self) -> Result<(), ProviderFailure> {
        let request = self.summary_request(
            vec![
                Message::system("You are a connectivity check. Reply with the single word: OK"),
                Message::user("ping"),
            ],
            16,
        );
        self.complete(request).await.map(|_| ())
    }
}

/// One request, in rig's message model (see [`crate::replay`]).
#[derive(Clone)]
pub(crate) struct RoundRequest {
    /// The whole conversation, a leading `system` message first.
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    pub additional_params: Option<Value>,
}

/// How a request switches thinking on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Thinking {
    /// The model decides when and how much to think.
    Adaptive,
    /// Thinking within this many tokens.
    Budget(u64),
}

/// The thinking budget at each effort drawboy offers for budgeted thinking
/// ([`crate::model::BUDGET_EFFORTS`]).
fn thinking_budget(effort: ReasoningEffort) -> u64 {
    match effort {
        ReasoningEffort::Minimal | ReasoningEffort::Low => 2_048,
        ReasoningEffort::Medium => 8_192,
        ReasoningEffort::High | ReasoningEffort::Xhigh | ReasoningEffort::Max => 16_384,
    }
}

/// A non-streaming completion's result.
#[derive(Debug)]
pub(crate) struct Completion {
    pub text: String,
    pub finish: Option<RoundFinish>,
    pub usage: Option<TokenUsage>,
}

/// Why the model stopped a round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RoundFinish {
    Stop,
    ToolUse,
    Length,
    ContentFilter,
}

impl From<FinishReason> for RoundFinish {
    fn from(reason: FinishReason) -> Self {
        match reason {
            FinishReason::Stop => RoundFinish::Stop,
            FinishReason::ToolCalls => RoundFinish::ToolUse,
            FinishReason::Length => RoundFinish::Length,
            FinishReason::ContentFilter => RoundFinish::ContentFilter,
            // Anthropic's classifier stop.
            FinishReason::Other(other) if other.eq_ignore_ascii_case("refusal") => {
                RoundFinish::ContentFilter
            }
            FinishReason::Other(_) => RoundFinish::Stop,
        }
    }
}

/// One event of a streaming round, provider-neutral.
#[derive(Debug)]
pub(crate) enum RoundEvent {
    /// Reply text.
    Text(String),
    /// Reasoning text for the reasoning item `key` (a per-round correlator).
    ReasoningDelta { key: String, text: String },
    /// The reasoning item `key`, complete — it replaces what its deltas accumulated.
    Reasoning { key: String, block: ReasoningBlock },
    /// A tool call began (`key` correlates it with its later events).
    ToolCallStart { key: String, name: String },
    /// A fragment of a tool call's raw argument text.
    ToolCallDelta { key: String, delta: String },
    /// A tool call, complete.
    ToolCall {
        key: String,
        name: String,
        input: Value,
        provider_ids: Option<ProviderCallIds>,
    },
    /// The provider's terminal record: the round ended normally.
    Finished {
        finish: Option<RoundFinish>,
        usage: Option<TokenUsage>,
    },
    /// The provider failed. Not necessarily the end of the stream (a malformed frame is
    /// followed by more), but a round whose stream ends without [`RoundEvent::Finished`] failed.
    Failed(ProviderFailure),
}

/// One open streaming round.
pub(crate) struct RoundStream {
    inner: StreamingCompletionResponse,
    kind: ProviderKind,
}

impl RoundStream {
    /// The next event; `None` when the stream ended.
    pub(crate) async fn next(&mut self) -> Option<RoundEvent> {
        loop {
            let item = self.inner.next().await?;
            let event = match item {
                Err(error) => RoundEvent::Failed(classify(&error)),
                Ok(StreamedAssistantContent::Text(text)) => RoundEvent::Text(text.text),
                Ok(StreamedAssistantContent::ReasoningDelta { id, reasoning, .. }) => {
                    RoundEvent::ReasoningDelta {
                        key: id,
                        text: reasoning,
                    }
                }
                Ok(StreamedAssistantContent::Reasoning { reasoning, id }) => {
                    RoundEvent::Reasoning {
                        key: id,
                        block: reasoning_block(reasoning),
                    }
                }
                Ok(StreamedAssistantContent::ToolCallDelta {
                    internal_call_id,
                    content,
                }) => match content {
                    ToolCallDeltaContent::Name(name) => RoundEvent::ToolCallStart {
                        key: internal_call_id,
                        name,
                    },
                    ToolCallDeltaContent::Delta(delta) => RoundEvent::ToolCallDelta {
                        key: internal_call_id,
                        delta,
                    },
                },
                Ok(StreamedAssistantContent::ToolCall {
                    tool_call,
                    internal_call_id,
                }) => RoundEvent::ToolCall {
                    key: internal_call_id,
                    name: tool_call.function.name,
                    input: tool_call.function.arguments,
                    provider_ids: tool_call.provider.map(|ids| ProviderCallIds {
                        call_id: Some(ids.call_id),
                        item_id: ids.item_id,
                    }),
                },
                Ok(StreamedAssistantContent::Final(record)) => RoundEvent::Finished {
                    finish: record.finish_reason.map(RoundFinish::from),
                    usage: normalize_usage(self.kind, &record.usage),
                },
                // Provider-native items rig does not model (hosted-tool results): nothing drawboy
                // renders or replays.
                Ok(StreamedAssistantContent::Unknown(_)) => continue,
            };
            return Some(event);
        }
    }
}

fn reasoning_block(reasoning: Reasoning) -> ReasoningBlock {
    ReasoningBlock {
        id: reasoning.id,
        pieces: reasoning
            .content
            .into_iter()
            .map(|content| match content {
                ReasoningContent::Text { text, signature } => {
                    ReasoningPiece::Text { text, signature }
                }
                ReasoningContent::Summary(text) => ReasoningPiece::Summary { text },
                ReasoningContent::Encrypted(data) => ReasoningPiece::Encrypted { data },
                ReasoningContent::Redacted { data } => ReasoningPiece::Redacted { data },
            })
            .collect(),
    }
}

/// rig reasoning from a stored block (the replay direction).
pub(crate) fn rig_reasoning(block: &ReasoningBlock) -> Reasoning {
    let mut reasoning = Reasoning {
        id: block.id.clone(),
        content: Vec::with_capacity(block.pieces.len()),
    };
    for piece in &block.pieces {
        reasoning.content.push(match piece {
            ReasoningPiece::Text { text, signature } => ReasoningContent::Text {
                text: text.clone(),
                signature: signature.clone(),
            },
            ReasoningPiece::Summary { text } => ReasoningContent::Summary(text.clone()),
            ReasoningPiece::Encrypted { data } => ReasoningContent::Encrypted(data.clone()),
            ReasoningPiece::Redacted { data } => ReasoningContent::Redacted { data: data.clone() },
        });
    }
    reasoning
}

/// Normalize rig's usage report (see [`TokenUsage`]): Anthropic's `input_tokens` already excludes
/// cached tokens; the OpenAI-shaped APIs include them. All zeros is rig's "not reported".
fn normalize_usage(kind: ProviderKind, usage: &Usage) -> Option<TokenUsage> {
    if usage.input_tokens == 0
        && usage.output_tokens == 0
        && usage.cached_input_tokens == 0
        && usage.cache_creation_input_tokens == 0
    {
        return None;
    }
    let input = match kind {
        ProviderKind::Anthropic | ProviderKind::Ollama => usage.input_tokens,
        ProviderKind::Deepseek
        | ProviderKind::Openai
        | ProviderKind::Minimax
        | ProviderKind::Zai => usage
            .input_tokens
            .saturating_sub(usage.cached_input_tokens + usage.cache_creation_input_tokens),
    };
    Some(TokenUsage {
        input,
        cache_read: usage.cached_input_tokens,
        cache_write: usage.cache_creation_input_tokens,
        output: usage.output_tokens,
        reasoning: usage.reasoning_tokens,
    })
}

/// Classify a rig failure. Structure first — the provider's error type and code, then the HTTP
/// status — and message wording only where a provider expresses a condition in nothing else
/// (context overflow, quota exhaustion on a 429).
pub(crate) fn classify(error: &CompletionError) -> ProviderFailure {
    let status = error
        .provider_response_status()
        .map(|status| status.as_u16());
    let body = error.provider_response_body();
    let parsed = body.and_then(|body| serde_json::from_str::<Value>(body).ok());
    let fields = parsed.as_ref().map(error_fields).unwrap_or_default();
    let retry_after = error.provider_response_headers().and_then(|headers| {
        retry_after(
            headers
                .get("retry-after-ms")
                .and_then(|value| value.to_str().ok()),
            headers
                .get("retry-after")
                .and_then(|value| value.to_str().ok()),
        )
    });
    let message = fields
        .message
        .clone()
        .or_else(|| body.map(str::to_owned))
        .unwrap_or_else(|| error.to_string());

    let class = class_from_codes(&fields)
        .or_else(|| status.map(|status| class_from_status(status, &message)))
        .unwrap_or_else(|| match error {
            CompletionError::HttpError(rig::http_client::Error::Instance(inner)) => {
                match inner.downcast_ref::<reqwest::Error>() {
                    Some(error) if error.is_timeout() => FailureClass::Timeout,
                    _ => FailureClass::Network,
                }
            }
            // A transport failure on a streaming provider arrives flattened to text; a
            // mid-stream error event without a recognizable code lands here too.
            CompletionError::HttpError(_) | CompletionError::ProviderError(_) => {
                FailureClass::Network
            }
            CompletionError::ProviderResponse(_) => {
                if is_context_overflow(&message) {
                    FailureClass::ContextOverflow
                } else {
                    FailureClass::Other
                }
            }
            CompletionError::RequestError(_) | CompletionError::UrlError(_) => {
                FailureClass::InvalidRequest
            }
            CompletionError::JsonError(_) | CompletionError::ResponseError(_) => {
                FailureClass::Other
            }
        });
    ProviderFailure {
        class,
        status,
        retry_after,
        detail: message.chars().take(DETAIL_CHARS).collect(),
    }
}

/// The structured fields of a provider error body: Anthropic `{"type":"error","error":{"type",
/// "message"}}`, OpenAI `{"error":{"type","code","message"}}` (and the Responses stream's
/// `{"type":"error","code","message"}` / `{"response":{"error":{…}}}`).
#[derive(Default)]
struct ErrorFields {
    kind: Option<String>,
    code: Option<String>,
    message: Option<String>,
}

fn error_fields(body: &Value) -> ErrorFields {
    let error = body
        .get("error")
        .filter(|error| error.is_object())
        .or_else(|| {
            body.pointer("/response/error")
                .filter(|error| error.is_object())
        })
        .unwrap_or(body);
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    ErrorFields {
        kind: text(error.get("type")).filter(|kind| kind != "error"),
        code: error.get("code").and_then(|code| {
            code.as_str()
                .map(str::to_owned)
                .or_else(|| code.as_u64().map(|code| code.to_string()))
        }),
        message: text(error.get("message")),
    }
}

fn class_from_codes(fields: &ErrorFields) -> Option<FailureClass> {
    let by_code = fields.code.as_deref().and_then(|code| match code {
        "context_length_exceeded" | "string_above_max_length" => {
            Some(FailureClass::ContextOverflow)
        }
        "rate_limit_exceeded" => Some(FailureClass::RateLimited),
        "insufficient_quota" | "billing_hard_limit_reached" => Some(FailureClass::QuotaExceeded),
        "invalid_api_key" => Some(FailureClass::Authentication),
        "model_not_found" => Some(FailureClass::InvalidRequest),
        "server_error" => Some(FailureClass::ServerError),
        "content_filter" | "content_policy_violation" => Some(FailureClass::ContentFiltered),
        _ => None,
    });
    by_code.or_else(|| {
        fields.kind.as_deref().and_then(|kind| match kind {
            "overloaded_error" => Some(FailureClass::Overloaded),
            "rate_limit_error" => Some(FailureClass::RateLimited),
            "api_error" | "server_error" => Some(FailureClass::ServerError),
            "authentication_error" => Some(FailureClass::Authentication),
            "permission_error" => Some(FailureClass::PermissionDenied),
            "not_found_error" => Some(FailureClass::InvalidRequest),
            "request_too_large" => Some(FailureClass::ContextOverflow),
            "billing_error" | "insufficient_quota" => Some(FailureClass::QuotaExceeded),
            "timeout_error" => Some(FailureClass::Timeout),
            "invalid_request_error" => Some(
                if fields.message.as_deref().is_some_and(is_context_overflow) {
                    FailureClass::ContextOverflow
                } else {
                    FailureClass::InvalidRequest
                },
            ),
            _ => None,
        })
    })
}

fn class_from_status(status: u16, message: &str) -> FailureClass {
    match status {
        400 | 422 if is_context_overflow(message) => FailureClass::ContextOverflow,
        400 | 404 | 422 => FailureClass::InvalidRequest,
        401 => FailureClass::Authentication,
        402 => FailureClass::QuotaExceeded,
        403 => FailureClass::PermissionDenied,
        408 => FailureClass::Timeout,
        409 => FailureClass::ServerError,
        413 => FailureClass::ContextOverflow,
        429 if is_quota_exhausted(message) => FailureClass::QuotaExceeded,
        429 => FailureClass::RateLimited,
        503 | 529 => FailureClass::Overloaded,
        500..=599 => FailureClass::ServerError,
        200..=299 => FailureClass::Other,
        _ => FailureClass::InvalidRequest,
    }
}

/// Context-overflow wording across providers — the one condition several express only in prose.
fn is_context_overflow(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    [
        "prompt is too long",
        "context length",
        "context window",
        "context_length",
        "maximum context",
        "too many tokens",
        "token limit",
        "input is too long",
        "reduce the length",
        "request too large",
        "exceeds the maximum",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

/// Quota wording on a 429, which otherwise reads as a transient rate limit.
fn is_quota_exhausted(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    ["quota", "billing", "insufficient balance", "credit"]
        .iter()
        .any(|needle| message.contains(needle))
}

/// How long the provider asked the caller to wait: `retry-after-ms` (milliseconds), else
/// `retry-after` (seconds, or an HTTP date).
fn retry_after(milliseconds: Option<&str>, seconds_or_date: Option<&str>) -> Option<Duration> {
    if let Some(ms) = milliseconds.and_then(|value| value.trim().parse::<f64>().ok())
        && ms.is_finite()
        && ms >= 0.0
    {
        return Some(Duration::from_secs_f64(ms / 1000.0));
    }
    let value = seconds_or_date?.trim();
    if let Ok(seconds) = value.parse::<f64>() {
        return (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds));
    }
    let at = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let wait = at.with_timezone(&chrono::Utc) - chrono::Utc::now();
    Some(wait.to_std().unwrap_or(Duration::ZERO))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelFacts, ModelSettings};

    fn configured(kind: ProviderKind, model: &str, settings: ModelSettings) -> Transport {
        let config = AssistantConfig::resolve(kind, "key", model, None, settings);
        Transport::connect(&config, &reqwest::Client::new()).unwrap()
    }

    fn transport(kind: ProviderKind, model: &str) -> Transport {
        configured(kind, model, ModelSettings::default())
    }

    fn with_facts(
        kind: ProviderKind,
        model: &str,
        facts: ModelFacts,
        effort: Option<ReasoningEffort>,
    ) -> Transport {
        configured(
            kind,
            model,
            ModelSettings {
                reasoning_effort: effort,
                facts,
                ..ModelSettings::default()
            },
        )
    }

    fn round(transport: &Transport, prompt_tokens: u64) -> RoundRequest {
        transport.round_request(Vec::new(), Vec::new(), prompt_tokens, "session-1")
    }

    fn params(request: &RoundRequest) -> Value {
        request.additional_params.clone().unwrap_or(Value::Null)
    }

    #[test]
    fn every_provider_connects() {
        for kind in ProviderKind::ALL {
            let model = kind.default_model();
            let transport = transport(kind, &model);
            assert_eq!(transport.kind(), kind);
            assert_eq!(transport.model_id(), model);
        }
    }

    #[test]
    fn output_caps_are_sent_where_required_or_needed() {
        // Anthropic requires a cap: the model's own, clamped to the headroom.
        let sonnet = transport(ProviderKind::Anthropic, "claude-sonnet-5");
        assert_eq!(sonnet.max_output_tokens(10_000), Some(128_000));
        let window = u64::from(sonnet.profile().window);
        assert_eq!(
            sonnet.max_output_tokens(window - 50_000),
            Some(50_000 - CONTEXT_SAFETY_TOKENS)
        );
        // An unknown Anthropic model gets the provider's fallback.
        let unknown = transport(ProviderKind::Anthropic, "claude-next");
        assert_eq!(unknown.max_output_tokens(1_000), Some(8_192));
        // Elsewhere the cap is sent only when the headroom is the tighter bound.
        let deepseek = transport(ProviderKind::Deepseek, "deepseek-v4-pro");
        assert_eq!(deepseek.max_output_tokens(10_000), None);
        let window = u64::from(deepseek.profile().window);
        let cap = u64::from(deepseek.profile().max_output.unwrap());
        assert_eq!(
            deepseek.max_output_tokens(window - cap / 2),
            Some(cap / 2 - CONTEXT_SAFETY_TOKENS)
        );
    }

    #[test]
    fn temperature_follows_the_model_data() {
        assert_eq!(
            round(&transport(ProviderKind::Openai, "gpt-5.6"), 0).temperature,
            None
        );
        assert_eq!(
            round(&transport(ProviderKind::Openai, "gpt-4o"), 0).temperature,
            Some(CHAT_TEMPERATURE)
        );
        assert_eq!(
            round(&transport(ProviderKind::Anthropic, "claude-next"), 0).temperature,
            None
        );
    }

    #[test]
    fn openai_requests_are_stateless_cached_and_show_their_reasoning() {
        let sent = params(&round(&transport(ProviderKind::Openai, "gpt-5.6"), 0));
        assert_eq!(sent["store"], false);
        assert_eq!(sent["prompt_cache_key"], "session-1");
        assert_eq!(sent["reasoning"]["summary"], "auto");
        assert!(sent["reasoning"].get("effort").is_none());

        let tuned = configured(
            ProviderKind::Openai,
            "gpt-5.6",
            ModelSettings {
                reasoning_effort: Some(ReasoningEffort::High),
                ..ModelSettings::default()
            },
        );
        assert_eq!(params(&round(&tuned, 0))["reasoning"]["effort"], "high");
        // A level the model does not take is dropped, not sent.
        let refused = configured(
            ProviderKind::Openai,
            "gpt-5.6",
            ModelSettings {
                reasoning_effort: Some(ReasoningEffort::Minimal),
                ..ModelSettings::default()
            },
        );
        assert!(
            params(&round(&refused, 0))["reasoning"]
                .get("effort")
                .is_none()
        );
    }

    #[test]
    fn anthropic_thinking_follows_the_reported_form() {
        // Adaptive: always on, summarized, with the operator's effort; no temperature.
        let adaptive = with_facts(
            ProviderKind::Anthropic,
            "claude-sonnet-4-6",
            ModelFacts {
                thinking: Some(ThinkingControl::Adaptive),
                ..ModelFacts::default()
            },
            Some(ReasoningEffort::High),
        );
        let request = round(&adaptive, 10_000);
        assert_eq!(
            params(&request)["thinking"],
            json!({ "type": "adaptive", "display": "summarized" })
        );
        assert_eq!(params(&request)["output_config"]["effort"], "high");
        assert_eq!(
            request.temperature, None,
            "the catalog accepts one, thinking does not"
        );

        // Budgeted: on only with an effort, the budget below the cap.
        let budget = with_facts(
            ProviderKind::Anthropic,
            "claude-haiku-4-5",
            ModelFacts {
                thinking: Some(ThinkingControl::Budget),
                ..ModelFacts::default()
            },
            Some(ReasoningEffort::Medium),
        );
        let request = round(&budget, 10_000);
        assert_eq!(
            params(&request)["thinking"],
            json!({ "type": "enabled", "budget_tokens": 8_192, "display": "summarized" })
        );
        assert!(params(&request).get("output_config").is_none());
        assert_eq!(request.temperature, None);
        // Little headroom: the budget shrinks under the cap, then thinking stays off.
        let window = u64::from(budget.profile().window);
        let tight = round(&budget, window - 5_000);
        let cap = tight.max_tokens.unwrap();
        assert_eq!(
            params(&tight)["thinking"]["budget_tokens"],
            json!(cap - MIN_ANSWER_TOKENS)
        );
        let starved = round(&budget, window - 1_500);
        assert!(params(&starved).get("thinking").is_none());
        // Without an effort, budgeted thinking stays off.
        let off = with_facts(
            ProviderKind::Anthropic,
            "claude-haiku-4-5",
            ModelFacts {
                thinking: Some(ThinkingControl::Budget),
                ..ModelFacts::default()
            },
            None,
        );
        assert!(round(&off, 0).additional_params.is_none());

        // Unprobed: the provider's own default applies.
        assert!(
            round(&transport(ProviderKind::Anthropic, "claude-next"), 0)
                .additional_params
                .is_none()
        );
    }

    #[test]
    fn ollama_sizes_its_context_and_drops_tools_a_model_cannot_call() {
        let ollama = with_facts(
            ProviderKind::Ollama,
            "gemma3:4b",
            ModelFacts {
                window: Some(131_072),
                tool_call: Some(false),
                ..ModelFacts::default()
            },
            None,
        );
        let tool = ToolDefinition {
            name: "t".into(),
            description: "d".into(),
            parameters: json!({ "type": "object" }),
        };
        let request = ollama.round_request(Vec::new(), vec![tool], 0, "s");
        assert_eq!(params(&request)["num_ctx"], 131_072);
        assert!(request.tools.is_empty());
        assert!(
            round(&transport(ProviderKind::Deepseek, "deepseek-v4-pro"), 0)
                .additional_params
                .is_none()
        );
    }

    #[test]
    fn summaries_think_as_little_as_the_model_allows() {
        let openai = transport(ProviderKind::Openai, "gpt-5.6");
        let request = openai.summary_request(Vec::new(), 4_000);
        assert_eq!(request.max_tokens, Some(4_000));
        assert!(request.tools.is_empty());
        let lightest = openai.profile().effort_levels[0];
        assert_eq!(params(&request)["reasoning"]["effort"], lightest.as_str());
        assert!(params(&request).get("prompt_cache_key").is_none());
    }

    #[test]
    fn usage_is_normalized_to_exclude_cached_input() {
        let usage = Usage {
            input_tokens: 1_000,
            output_tokens: 200,
            total_tokens: 1_200,
            cached_input_tokens: 800,
            cache_creation_input_tokens: 0,
            tool_use_prompt_tokens: 0,
            reasoning_tokens: 50,
        };
        let openai = normalize_usage(ProviderKind::Openai, &usage).unwrap();
        assert_eq!(openai.input, 200);
        assert_eq!(openai.cache_read, 800);
        assert_eq!(openai.prompt_tokens(), 1_000);
        let anthropic = normalize_usage(ProviderKind::Anthropic, &usage).unwrap();
        assert_eq!(anthropic.input, 1_000);
        assert_eq!(anthropic.prompt_tokens(), 1_800);
        assert_eq!(normalize_usage(ProviderKind::Openai, &Usage::new()), None);
    }

    fn provider_error(status: u16, body: &str) -> CompletionError {
        CompletionError::ProviderResponse(rig::ProviderResponseError::new(
            axum::http::StatusCode::from_u16(status).unwrap(),
            body,
        ))
    }

    #[test]
    fn failures_are_classified_by_structure_first() {
        let overloaded = classify(&provider_error(
            529,
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        ));
        assert_eq!(overloaded.class, FailureClass::Overloaded);
        assert_eq!(overloaded.status, Some(529));
        assert_eq!(overloaded.detail, "Overloaded");

        let overflow = classify(&provider_error(
            400,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#,
        ));
        assert_eq!(overflow.class, FailureClass::ContextOverflow);

        let quota = classify(&provider_error(
            429,
            r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota","code":"insufficient_quota"}}"#,
        ));
        assert_eq!(quota.class, FailureClass::QuotaExceeded);

        let limited = classify(&provider_error(429, r#"{"error":{"message":"slow down"}}"#));
        assert_eq!(limited.class, FailureClass::RateLimited);
        assert!(limited.class.is_transient());

        let openai_overflow = classify(&provider_error(
            400,
            r#"{"error":{"message":"too long","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
        ));
        assert_eq!(openai_overflow.class, FailureClass::ContextOverflow);

        assert_eq!(
            classify(&provider_error(401, "nope")).class,
            FailureClass::Authentication
        );
        assert_eq!(
            classify(&provider_error(502, "<html>")).class,
            FailureClass::ServerError
        );
        assert_eq!(
            classify(&CompletionError::ProviderError("connection reset".into())).class,
            FailureClass::Network
        );
        assert_eq!(
            classify(&CompletionError::RequestError("bad".into())).class,
            FailureClass::InvalidRequest
        );
        // A mid-stream error event (no HTTP status) is classified by its body.
        let mid_stream = classify(&CompletionError::ProviderResponse(
            rig::ProviderResponseError::without_status(
                r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#,
            ),
        ));
        assert_eq!(mid_stream.class, FailureClass::Overloaded);
        assert_eq!(mid_stream.status, None);
    }

    #[test]
    fn retry_after_reads_milliseconds_seconds_and_dates() {
        assert_eq!(
            retry_after(Some("1500"), Some("9")),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(retry_after(None, Some("3")), Some(Duration::from_secs(3)));
        let future = (chrono::Utc::now() + chrono::Duration::seconds(30)).to_rfc2822();
        let wait = retry_after(None, Some(&future)).unwrap();
        assert!(wait <= Duration::from_secs(30) && wait >= Duration::from_secs(25));
        let past = (chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc2822();
        assert_eq!(retry_after(None, Some(&past)), Some(Duration::ZERO));
        assert_eq!(retry_after(None, Some("soon")), None);
        assert_eq!(retry_after(None, None), None);
    }

    #[test]
    fn finish_reasons_map_to_round_ends() {
        assert_eq!(
            RoundFinish::from(FinishReason::ToolCalls),
            RoundFinish::ToolUse
        );
        assert_eq!(
            RoundFinish::from(FinishReason::Other("refusal".into())),
            RoundFinish::ContentFilter
        );
        assert_eq!(
            RoundFinish::from(FinishReason::Other("end_turn".into())),
            RoundFinish::Stop
        );
    }

    #[test]
    fn reasoning_round_trips_between_rig_and_the_transcript() {
        let mut rig = Reasoning::new_with_signature("think", Some("sig".into()));
        rig.id = Some("rs_1".into());
        rig.content.push(ReasoningContent::Encrypted("blob".into()));
        let block = reasoning_block(rig.clone());
        assert_eq!(block.id.as_deref(), Some("rs_1"));
        assert_eq!(rig_reasoning(&block), rig);
    }
}
