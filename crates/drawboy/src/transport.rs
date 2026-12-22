//! The provider transport: rig-core as the pipe to a model — one streaming completion per round.
//!
//! drawboy owns everything around the pipe (the tool loop, the transcript, what a request
//! replays, retries); this module owns the pipe itself. It builds a provider's model once per
//! configuration on the host's HTTP client (one connection pool, one TLS and proxy policy),
//! shapes each request's parameters from the model's frozen [`ModelProfile`], maps rig's stream
//! events onto drawboy's [`RoundEvent`]s, normalizes token usage, and classifies every failure
//! into a [`ProviderFailure`].

use std::time::Duration;

use futures::StreamExt;
use rig::DynModel;
use rig::completion::{CacheRetention, CompletionRequest, FinishReason, ToolDefinition, Usage};
use rig::error::ProviderError;
use rig::message::{AssistantContent as RigContent, CallId, Message, Origin as RigOrigin};
use rig::operation::Completion as CompletionOperation;
use rig::providers::anthropic::AnthropicConfig;
use rig::providers::ollama::OllamaConfig;
use rig::providers::ollama::extension::OllamaOptions;
use rig::providers::openai::OpenAIConfig;
use rig::providers::openai::wire::{self as openai_wire, Auth, Dialect, Quirks};
use rig::streaming::{CompletionStream, Item, PartKind, StreamEvent};
use serde_json::{Map, Value, json};

use crate::config::{ModelConfig, ReasoningEffort};
use crate::failure::{FailureClass, ProviderFailure};
use crate::http_client::rig::RigHttpClient;
use crate::http_client::{HttpError, SharedHttpClient};
use crate::model::{ModelProfile, ThinkingControl};
use crate::provider::ProviderKind;
use crate::think::strip_think;
use crate::transcript::{ProviderCall, ReasoningBlock, WireOrigin};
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

/// The dialect of a server at an endpoint the operator names
/// ([`ProviderKind::OpenaiCompatible`]): OpenAI's own Chat Completions conventions, with the key
/// sent only when there is one — a self-hosted server usually takes none.
const COMPATIBLE: Dialect = Dialect::gateway("openai_compatible", "", "").with_quirks(compatible());

const fn compatible() -> Quirks {
    let mut quirks = Quirks::openai();
    quirks.auth = Auth::OptionalBearer;
    quirks
}

/// One configured model, ready to serve requests. Built once per configuration and cheap to
/// clone: every clone shares the provider's model and its connection pool.
#[derive(Clone)]
pub struct Transport {
    /// The provider's id: what a round's origin records.
    provider: String,
    kind: ProviderKind,
    model_id: String,
    profile: ModelProfile,
    reasoning_effort: Option<ReasoningEffort>,
    backend: Backend,
}

/// What answers the requests: a provider over rig, or — in the engine's own tests — a script.
#[derive(Clone)]
enum Backend {
    Rig(DynModel<CompletionOperation>),
    #[cfg(test)]
    Scripted(scripted::Script),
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
    /// The model `config` names, on the host's `http` client (its pool, timeouts, TLS and proxy
    /// settings serve every request). Nothing is sent until a request is made: an unreachable
    /// endpoint or a refused key is a request's failure.
    pub fn connect(config: &ModelConfig, http: &SharedHttpClient) -> Self {
        let http = RigHttpClient::from(http.clone());
        let key = config.api_key().expose();
        let base = config.base_url();
        let model = config.model();
        let openai = |dialect: &Dialect| {
            let mut provider = OpenAIConfig::with_key(dialect, key);
            if let Some(base) = base {
                provider = provider.with_base_url(base);
            }
            provider.connect(http.clone())
        };
        let model: DynModel<CompletionOperation> = match config.kind() {
            ProviderKind::Openai => openai(&openai_wire::OPENAI).responses(model).erase(),
            ProviderKind::Deepseek => openai(&openai_wire::DEEPSEEK).chat(model).erase(),
            ProviderKind::Minimax => openai(&openai_wire::MINIMAX).chat(model).erase(),
            ProviderKind::Zai => openai(&openai_wire::ZAI).chat(model).erase(),
            ProviderKind::OpenaiCompatible => openai(&COMPATIBLE).chat(model).erase(),
            ProviderKind::Anthropic => {
                let mut provider = AnthropicConfig::new(key);
                if let Some(base) = base {
                    provider = provider.with_base_url(base);
                }
                provider.connect(http).completion(model).erase()
            }
            ProviderKind::Ollama => {
                let mut daemon = OllamaConfig::new();
                if let Some(base) = base {
                    daemon = daemon.with_base_url(base);
                }
                if !key.is_empty() {
                    daemon = daemon.with_api_key(key);
                }
                // The native `/api/chat`: the only route that takes `num_ctx`.
                daemon.connect(http).native_completion(model).erase()
            }
        };
        Self {
            provider: config.provider().to_owned(),
            kind: config.kind(),
            model_id: config.model().to_owned(),
            profile: config.profile().clone(),
            reasoning_effort: config.reasoning_effort(),
            backend: Backend::Rig(model),
        }
    }

    /// A transport answering from `script` — the engine's test seam.
    #[cfg(test)]
    pub(crate) fn scripted(
        kind: ProviderKind,
        model_id: &str,
        profile: ModelProfile,
        script: scripted::Script,
    ) -> Self {
        Self {
            provider: kind.id().to_owned(),
            kind,
            model_id: model_id.to_owned(),
            profile,
            reasoning_effort: None,
            backend: Backend::Scripted(script),
        }
    }

    /// The provider's id.
    pub fn provider(&self) -> &str {
        &self.provider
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
            | ProviderKind::Ollama
            | ProviderKind::OpenaiCompatible => {}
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
            num_ctx: self.num_ctx(),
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
            num_ctx: self.num_ctx(),
        }
    }

    /// The parameters every request of this provider carries.
    fn base_params(&self) -> Map<String, Value> {
        let mut params = Map::new();
        if self.kind == ProviderKind::Openai {
            // drawboy replays the whole conversation on every request; nothing needs storing
            // server-side, and a stateless request keeps reasoning items self-contained (rig
            // then asks for the encrypted reasoning a replay hands back).
            params.insert("store".into(), json!(false));
        }
        params
    }

    /// The context window to allocate, where the provider must be told: an Ollama daemon
    /// silently truncates to its small default otherwise.
    fn num_ctx(&self) -> Option<u32> {
        self.kind
            .profile()
            .needs_explicit_num_ctx
            .then_some(self.profile.window)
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

    /// rig's request for `request`, with the parameters this provider always carries.
    fn build(&self, request: RoundRequest) -> CompletionRequest {
        let RoundRequest {
            messages,
            tools,
            max_tokens,
            temperature,
            additional_params,
            num_ctx,
        } = request;
        let mut built = CompletionRequest::from(messages);
        built.tools = tools;
        built.max_tokens = max_tokens;
        built.temperature = temperature;
        built.additional_params = additional_params;
        // A finish reason outside rig's vocabulary — a compatible server's own spelling — ends
        // the round as a stop, as the round's content says; it never fails a turn whose output
        // arrived whole.
        built.accept_unknown_finish_reasons = true;
        if self.kind == ProviderKind::Anthropic {
            // Automatic prompt caching: the provider places the breakpoint on the growing
            // conversation prefix, so each round reads the prefix the previous round wrote.
            built.options.cache = Some(CacheRetention::Short);
        }
        if let Some(num_ctx) = num_ctx {
            built = built.provider_option(OllamaOptions::default().num_ctx(num_ctx));
        }
        built
    }

    /// Open one streaming round. A request rig refuses to encode fails here; everything else —
    /// the request itself goes out on the stream's first poll — arrives on the stream.
    pub(crate) async fn stream(
        &self,
        request: RoundRequest,
    ) -> Result<RoundStream, ProviderFailure> {
        match &self.backend {
            Backend::Rig(model) => {
                let stream = model
                    .stream(self.build(request))
                    .map_err(|error| classify(&error))?;
                Ok(RoundStream::Rig(Box::new(RigRound {
                    stream: Some(stream),
                })))
            }
            #[cfg(test)]
            Backend::Scripted(script) => script.stream(request),
        }
    }

    /// One non-streaming completion: the summarizer's and the connectivity probe's call.
    pub(crate) async fn complete(
        &self,
        request: RoundRequest,
    ) -> Result<Completion, ProviderFailure> {
        let response = match &self.backend {
            Backend::Rig(model) => model
                .call(self.build(request))
                .await
                .map_err(|error| classify(&error))?,
            #[cfg(test)]
            Backend::Scripted(script) => return script.complete(request),
        };
        let text = response.text();
        let text = if self.kind.profile().inline_think {
            strip_think(&text)
        } else {
            text
        };
        Ok(Completion {
            text: text.trim().to_owned(),
            finish: response.finish_reason().map(RoundFinish::from),
            usage: normalize_usage(&response.usage),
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
#[derive(Clone, Debug)]
pub(crate) struct RoundRequest {
    /// The whole conversation, a leading `system` message first.
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    /// Provider parameters beyond the portable ones, merged into the request body last.
    pub additional_params: Option<Value>,
    /// The context window an Ollama daemon must allocate.
    pub num_ctx: Option<u32>,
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
            FinishReason::ToolCalls => RoundFinish::ToolUse,
            FinishReason::Length => RoundFinish::Length,
            FinishReason::ContentFilter => RoundFinish::ContentFilter,
            // Anthropic's classifier stop.
            FinishReason::Other(other) if other.eq_ignore_ascii_case("refusal") => {
                RoundFinish::ContentFilter
            }
            _ => RoundFinish::Stop,
        }
    }
}

/// One event of a streaming round, provider-neutral. `key` correlates a stream part's events (a
/// per-round correlator, never persisted).
#[derive(Debug)]
pub(crate) enum RoundEvent {
    /// Reply text.
    Text { key: String, text: String },
    /// The text part `key` ended; the provider's own item for it, if the provider has one.
    TextEnd { key: String, native: Option<Value> },
    /// Reasoning text.
    ReasoningDelta { key: String, text: String },
    /// The reasoning item `key`, complete — it replaces what its deltas accumulated.
    Reasoning { key: String, block: ReasoningBlock },
    /// A tool call began.
    ToolCallStart { key: String, name: String },
    /// A fragment of a tool call's raw argument text.
    ToolCallDelta { key: String, delta: String },
    /// A tool call, complete. `input` is the arguments object — or, when the model's arguments
    /// were not one, their raw text, which the schema check then refuses.
    ToolCall {
        key: String,
        name: String,
        input: Value,
        provider: Option<ProviderCall>,
    },
    /// The provider's terminal record: the round ended normally.
    Finished {
        finish: Option<RoundFinish>,
        usage: Option<TokenUsage>,
        /// The wire the round came over, as the provider's reply named it.
        origin: Option<WireOrigin>,
    },
    /// The provider failed. A round whose stream ends without [`RoundEvent::Finished`] failed.
    Failed(ProviderFailure),
}

/// One open streaming round.
pub(crate) enum RoundStream {
    Rig(Box<RigRound>),
    #[cfg(test)]
    Scripted(scripted::Round),
}

impl RoundStream {
    /// The next event; `None` when the stream ended.
    pub(crate) async fn next(&mut self) -> Option<RoundEvent> {
        match self {
            RoundStream::Rig(round) => round.next().await,
            #[cfg(test)]
            RoundStream::Scripted(round) => round.next().await,
        }
    }
}

/// A round streaming from rig: its events, then the reply rig folded from them.
pub(crate) struct RigRound {
    /// `None` once the reply ended or failed.
    stream: Option<CompletionStream>,
}

impl RigRound {
    async fn next(&mut self) -> Option<RoundEvent> {
        loop {
            let stream = self.stream.as_mut()?;
            match stream.next().await {
                // The error is the stream's last item.
                Some(Err(error)) => {
                    self.stream = None;
                    return Some(RoundEvent::Failed(classify(&error)));
                }
                Some(Ok(Item::Event(event))) => {
                    if let Some(event) = round_event(event) {
                        return Some(event);
                    }
                }
                // A payload rig does not model: nothing drawboy renders or replays.
                Some(Ok(Item::Unknown(_))) => {}
                None => {
                    let stream = self.stream.take()?;
                    return Some(match stream.finish().await {
                        Ok(reply) => RoundEvent::Finished {
                            finish: reply.finish_reason().map(RoundFinish::from),
                            usage: normalize_usage(&reply.usage),
                            origin: Some(wire_origin(&reply.origin)),
                        },
                        // Most often the stream's end without the provider's (`Truncated`).
                        Err(error) => RoundEvent::Failed(classify(&error)),
                    });
                }
            }
        }
    }
}

/// One rig stream event as drawboy's, keyed by the stream part it belongs to. A part's start
/// carries nothing drawboy shows but a call's name; images and provider-only items are nothing
/// drawboy renders or replays.
fn round_event(event: StreamEvent) -> Option<RoundEvent> {
    let key = |part: rig::streaming::Part| part.index().to_string();
    Some(match event {
        StreamEvent::Start {
            part,
            kind: PartKind::ToolCall,
            name,
        } => RoundEvent::ToolCallStart {
            key: key(part),
            name: name.map(String::from).unwrap_or_default(),
        },
        StreamEvent::Start { .. } => return None,
        StreamEvent::Text { part, text } => RoundEvent::Text {
            key: key(part),
            text,
        },
        StreamEvent::Reasoning { part, text } => RoundEvent::ReasoningDelta {
            key: key(part),
            text,
        },
        StreamEvent::Arguments { part, json } => RoundEvent::ToolCallDelta {
            key: key(part),
            delta: json,
        },
        StreamEvent::End { part, content } => {
            let native = content.native_item().cloned();
            match content {
                RigContent::Text(_) => RoundEvent::TextEnd {
                    key: key(part),
                    native,
                },
                RigContent::Reasoning(reasoning) => RoundEvent::Reasoning {
                    key: key(part),
                    block: ReasoningBlock {
                        text: reasoning.text,
                        redacted: reasoning.redacted,
                        native,
                    },
                },
                RigContent::ToolCall(call) => {
                    let input = match call.function.invalid_arguments {
                        Some(raw) => Value::String(raw),
                        None => Value::Object(call.function.arguments),
                    };
                    RoundEvent::ToolCall {
                        key: key(part),
                        name: call.function.name.into(),
                        input,
                        provider: provider_call(&call.id, native),
                    }
                }
                _ => return None,
            }
        }
    })
}

/// What the provider issued for a call: its id (a call rig had to identify itself carries none)
/// and its item.
fn provider_call(id: &CallId, native: Option<Value>) -> Option<ProviderCall> {
    let id = id.provider().map(|id| id.as_str().to_owned());
    (id.is_some() || native.is_some()).then_some(ProviderCall { id, native })
}

/// The wire a reply came over, as drawboy keeps it.
fn wire_origin(origin: &RigOrigin) -> WireOrigin {
    WireOrigin {
        api: origin.api.as_str().to_owned(),
        provider: origin.provider.clone(),
        context: origin.context.and_then(|fingerprint| {
            serde_json::to_value(fingerprint)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
        }),
    }
}

/// rig's account of a request's tokens as drawboy keeps it (see [`TokenUsage`]): every input
/// counter of rig's includes the cached part, drawboy's `input` excludes it.
fn normalize_usage(usage: &Usage) -> Option<TokenUsage> {
    if !usage.is_reported() {
        return None;
    }
    let cache_read = usage.cached_input_tokens.unwrap_or(0);
    let cache_write = usage.cache_creation_input_tokens.unwrap_or(0);
    Some(TokenUsage {
        input: usage
            .input_tokens
            .unwrap_or(0)
            .saturating_sub(cache_read + cache_write),
        cache_read,
        cache_write,
        output: usage.output_tokens.unwrap_or(0),
        reasoning: usage.reasoning_tokens.unwrap_or(0),
    })
}

/// Classify a rig failure. Structure first — the provider's error type and code, then the HTTP
/// status — and message wording only where a provider expresses a condition in nothing else
/// (context overflow, quota exhaustion on a 429).
pub(crate) fn classify(error: &ProviderError) -> ProviderFailure {
    if let Some(response) = error.provider_response() {
        return classify_response(
            response.status.map(|status| status.as_u16()),
            &response.body,
            error.provider_response_headers(),
        );
    }
    let class = match error {
        ProviderError::Http(failure) => match failure.as_ref() {
            rig::http_client::Error::Instance(inner)
                if inner
                    .downcast_ref::<HttpError>()
                    .is_some_and(HttpError::is_timeout) =>
            {
                FailureClass::Timeout
            }
            _ => FailureClass::Network,
        },
        // The reply ended without the provider's end.
        ProviderError::Truncated => FailureClass::Truncated,
        // A failure the provider reported in prose alone.
        ProviderError::Provider(message) if is_context_overflow(message) => {
            FailureClass::ContextOverflow
        }
        ProviderError::Provider(_) => FailureClass::Network,
        ProviderError::Request(_) | ProviderError::Url(_) | ProviderError::UnsupportedOption(_) => {
            FailureClass::InvalidRequest
        }
        _ => FailureClass::Other,
    };
    ProviderFailure {
        class,
        status: None,
        retry_after: None,
        detail: error.to_string().chars().take(DETAIL_CHARS).collect(),
    }
}

/// Classify a provider's error reply: its status (none for an error event mid-stream), its body,
/// and its headers.
pub(crate) fn classify_response(
    status: Option<u16>,
    body: &str,
    headers: Option<&http::HeaderMap>,
) -> ProviderFailure {
    let parsed = serde_json::from_str::<Value>(body).ok();
    let fields = parsed.as_ref().map(error_fields).unwrap_or_default();
    let retry_after = headers.and_then(|headers| {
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
        .unwrap_or_else(|| body.trim().to_owned());
    let class = class_from_codes(&fields)
        .or_else(|| status.map(|status| class_from_status(status, &message)))
        .unwrap_or(if is_context_overflow(&message) {
            FailureClass::ContextOverflow
        } else {
            FailureClass::Other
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

/// The engine's test provider: rounds and summaries scripted in drawboy's own terms, every
/// request kept for inspection. It answers in the events [`RigRound`] produces, so the engine is
/// tested apart from rig, whose mapping the over-the-wire suite drives against a real HTTP mock.
#[cfg(test)]
pub(crate) mod scripted {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use super::{Completion, ProviderFailure, RoundEvent, RoundRequest, RoundStream};
    use crate::failure::FailureClass;

    /// One step of a scripted round.
    #[derive(Debug)]
    pub(crate) enum Step {
        Event(Box<RoundEvent>),
        /// Silence from here on, for good: a provider that stalled.
        Stall,
    }

    impl From<RoundEvent> for Step {
        fn from(event: RoundEvent) -> Self {
            Step::Event(Box::new(event))
        }
    }

    /// A provider answering from a script, cheap to clone (clones share the script and the
    /// record of requests).
    #[derive(Clone, Default)]
    pub(crate) struct Script(Arc<Mutex<State>>);

    #[derive(Default)]
    struct State {
        rounds: VecDeque<Vec<Step>>,
        summaries: VecDeque<Result<Completion, ProviderFailure>>,
        round_requests: Vec<RoundRequest>,
        summary_requests: Vec<RoundRequest>,
    }

    impl Script {
        /// Answer the stream calls with `rounds`, in order.
        pub(crate) fn rounds(rounds: Vec<Vec<Step>>) -> Self {
            let script = Self::default();
            script.0.lock().unwrap().rounds = rounds.into();
            script
        }

        /// Answer the next stream call — before every round queued so far — with `round`.
        pub(crate) fn first(self, round: Vec<Step>) -> Self {
            self.0.lock().unwrap().rounds.push_front(round);
            self
        }

        /// Answer the summarizer's calls with `summaries`, in order.
        pub(crate) fn summaries(self, summaries: Vec<Result<Completion, ProviderFailure>>) -> Self {
            self.0.lock().unwrap().summaries = summaries.into();
            self
        }

        /// Every round request made so far.
        pub(crate) fn round_requests(&self) -> Vec<RoundRequest> {
            self.0.lock().unwrap().round_requests.clone()
        }

        /// Every summary request made so far.
        pub(crate) fn summary_requests(&self) -> Vec<RoundRequest> {
            self.0.lock().unwrap().summary_requests.clone()
        }

        pub(super) fn stream(&self, request: RoundRequest) -> Result<RoundStream, ProviderFailure> {
            let mut state = self.0.lock().unwrap();
            state.round_requests.push(request);
            let round = state.rounds.pop_front().ok_or_else(|| {
                ProviderFailure::new(
                    FailureClass::InvalidRequest,
                    "the script has no more rounds",
                )
            })?;
            Ok(RoundStream::Scripted(Round {
                steps: round.into(),
            }))
        }

        pub(super) fn complete(
            &self,
            request: RoundRequest,
        ) -> Result<Completion, ProviderFailure> {
            let mut state = self.0.lock().unwrap();
            state.summary_requests.push(request);
            state.summaries.pop_front().unwrap_or_else(|| {
                Err(ProviderFailure::new(
                    FailureClass::InvalidRequest,
                    "the script has no more summaries",
                ))
            })
        }
    }

    /// One scripted round, streaming.
    pub(crate) struct Round {
        steps: VecDeque<Step>,
    }

    impl Round {
        pub(super) async fn next(&mut self) -> Option<RoundEvent> {
            match self.steps.pop_front()? {
                Step::Event(event) => Some(*event),
                Step::Stall => futures::future::pending().await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rig::message::{Reasoning, Text, ToolCall, ToolFunction, ToolName};
    use serde_json::json;

    use super::*;
    use crate::model::{ModelFacts, ModelSettings};

    fn configured(kind: ProviderKind, model: &str, settings: ModelSettings) -> Transport {
        let config = ModelConfig::new(kind, "key", model).with_settings(settings);
        Transport::connect(&config, &SharedHttpClient::reqwest())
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
            let model = match kind.default_model() {
                model if model.is_empty() => "served-model".to_owned(),
                model => model,
            };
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
    fn anthropic_requests_ask_for_automatic_caching() {
        let anthropic = transport(ProviderKind::Anthropic, "claude-sonnet-5");
        let built = anthropic.build(round(&anthropic, 0));
        assert_eq!(built.options.cache, Some(CacheRetention::Short));
        assert!(built.accept_unknown_finish_reasons);
        let deepseek = transport(ProviderKind::Deepseek, "deepseek-v4-pro");
        assert_eq!(deepseek.build(round(&deepseek, 0)).options.cache, None);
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
        let tool = ToolDefinition::new(
            ToolName::new("t").unwrap(),
            "d",
            json!({ "type": "object" }),
        );
        let request = ollama.round_request(Vec::new(), vec![tool], 0, "s");
        assert_eq!(request.num_ctx, Some(131_072));
        assert!(request.additional_params.is_none());
        assert!(request.tools.is_empty());
        assert!(!ollama.build(request).provider_options.is_empty());
        let deepseek = round(&transport(ProviderKind::Deepseek, "deepseek-v4-pro"), 0);
        assert!(deepseek.additional_params.is_none());
        assert_eq!(deepseek.num_ctx, None);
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
        let usage = Usage::new()
            .input_tokens(1_000)
            .output_tokens(200)
            .cached_input_tokens(800)
            .reasoning_tokens(50);
        let normalized = normalize_usage(&usage).unwrap();
        assert_eq!(normalized.input, 200);
        assert_eq!(normalized.cache_read, 800);
        assert_eq!(normalized.reasoning, 50);
        assert_eq!(normalized.prompt_tokens(), 1_000);
        assert_eq!(normalize_usage(&Usage::new()), None);
    }

    #[test]
    fn failures_are_classified_by_structure_first() {
        let overloaded = classify_response(
            Some(529),
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            None,
        );
        assert_eq!(overloaded.class, FailureClass::Overloaded);
        assert_eq!(overloaded.status, Some(529));
        assert_eq!(overloaded.detail, "Overloaded");

        let overflow = classify_response(
            Some(400),
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#,
            None,
        );
        assert_eq!(overflow.class, FailureClass::ContextOverflow);

        let quota = classify_response(
            Some(429),
            r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota","code":"insufficient_quota"}}"#,
            None,
        );
        assert_eq!(quota.class, FailureClass::QuotaExceeded);

        let limited = classify_response(Some(429), r#"{"error":{"message":"slow down"}}"#, None);
        assert_eq!(limited.class, FailureClass::RateLimited);
        assert!(limited.class.is_transient());

        let openai_overflow = classify_response(
            Some(400),
            r#"{"error":{"message":"too long","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
            None,
        );
        assert_eq!(openai_overflow.class, FailureClass::ContextOverflow);

        assert_eq!(
            classify_response(Some(401), "nope", None).class,
            FailureClass::Authentication
        );
        assert_eq!(
            classify_response(Some(502), "<html>", None).class,
            FailureClass::ServerError
        );
        // A mid-stream error event (no HTTP status) is classified by its body.
        let mid_stream = classify_response(
            None,
            r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#,
            None,
        );
        assert_eq!(mid_stream.class, FailureClass::Overloaded);
        assert_eq!(mid_stream.status, None);

        // rig's own failures.
        assert_eq!(
            classify(&ProviderError::Provider("connection reset".into())).class,
            FailureClass::Network
        );
        assert_eq!(
            classify(&ProviderError::request("bad")).class,
            FailureClass::InvalidRequest
        );
        assert_eq!(
            classify(&ProviderError::Truncated).class,
            FailureClass::Truncated
        );
        let rejected = classify(&ProviderError::from_http_response(
            http::StatusCode::FORBIDDEN,
            r#"{"error":{"message":"no access to this model"}}"#,
        ));
        assert_eq!(rejected.class, FailureClass::PermissionDenied);
        assert_eq!(rejected.detail, "no access to this model");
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
    fn stream_parts_become_round_events_with_their_provider_items() {
        let reasoning = RigContent::Reasoning(Reasoning::new("think"))
            .with_native(json!({"type": "thinking", "thinking": "think", "signature": "sig"}));
        let Some(RoundEvent::Reasoning { key, block }) = round_event(StreamEvent::End {
            part: part(0),
            content: reasoning,
        }) else {
            panic!("a reasoning block");
        };
        assert_eq!(key, "0");
        assert_eq!(block.text, "think");
        assert_eq!(block.native.unwrap()["signature"], "sig");

        let call = RigContent::ToolCall(ToolCall::from_wire(
            "toolu_1",
            ToolFunction::new(ToolName::new("save").unwrap(), json!({"title": "milk"})),
        ));
        let Some(RoundEvent::ToolCall {
            name,
            input,
            provider,
            ..
        }) = round_event(StreamEvent::End {
            part: part(1),
            content: call,
        })
        else {
            panic!("a tool call");
        };
        assert_eq!(name, "save");
        assert_eq!(input, json!({"title": "milk"}));
        assert_eq!(provider.unwrap().id.as_deref(), Some("toolu_1"));

        // Arguments that were never an object reach the schema check as the text they were.
        let broken = RigContent::ToolCall(ToolCall::from_wire(
            "call_2",
            ToolFunction::parse(ToolName::new("save").unwrap(), "{\"title\": "),
        ));
        let Some(RoundEvent::ToolCall { input, .. }) = round_event(StreamEvent::End {
            part: part(2),
            content: broken,
        }) else {
            panic!("a tool call");
        };
        assert_eq!(input, json!("{\"title\": "));

        let text = RigContent::Text(Text::new("hi"));
        assert!(matches!(
            round_event(StreamEvent::End {
                part: part(3),
                content: text
            }),
            Some(RoundEvent::TextEnd { native: None, .. })
        ));
    }

    /// A stream part, as rig numbers them (its constructor is rig's own).
    fn part(index: u32) -> rig::streaming::Part {
        serde_json::from_value(json!(index)).unwrap()
    }

    #[test]
    fn a_wire_origin_keeps_the_context_fingerprint_as_hex() {
        let mut origin = RigOrigin::new("anthropic.messages", "anthropic", "claude-sonnet-5");
        origin.context = Some(serde_json::from_value(json!("00000000deadbeef")).unwrap());
        assert_eq!(
            wire_origin(&origin),
            WireOrigin {
                api: "anthropic.messages".into(),
                provider: "anthropic".into(),
                context: Some("00000000deadbeef".into()),
            }
        );
    }
}
