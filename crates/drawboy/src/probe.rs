//! Asking a provider's own API about a model: the most authoritative source there is, and the
//! only one for what the data layers cannot know — a local daemon's models, a model's thinking
//! form.
//!
//! Three answer ([`crate::ModelProbe`]): Anthropic's Models API (`GET /v1/models/{id}`: limits,
//! image input, thinking forms, effort levels), an Ollama daemon (`POST /api/show`: trained
//! context and capabilities; `GET /api/tags`: its ready models), and an OpenAI-compatible server
//! (`GET /models`: the window it serves a model with, where it says). A host measures the
//! facts when a configuration is saved or adopted and stores them with it
//! ([`crate::ModelSettings::facts`]); [`crate::resolve_model`] ranks them above every data layer.

use serde_json::{Value, json};

use url::Url;

use crate::api_key::ApiKey;
use crate::config::ReasoningEffort;
use crate::http_client::SharedHttpClient;
use crate::management::{ManagementError, ManagementRequest, fetch_json};
use crate::model::{ModelFacts, ThinkingControl};
use crate::provider::{ModelProbe, ProviderKind};

/// The Anthropic API version the Models API is called under.
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Ask the provider about `model`. Providers whose API reports nothing beyond ids answer empty
/// facts.
pub async fn probe_model(
    http: &SharedHttpClient,
    kind: ProviderKind,
    base_url: Option<&str>,
    api_key: &ApiKey,
    model: &str,
) -> Result<ModelFacts, ManagementError> {
    let base = kind.api_base(base_url);
    match kind.profile().model_probe {
        ModelProbe::None => Ok(ModelFacts::default()),
        ModelProbe::AnthropicModels => {
            let mut url = Url::parse(&base)
                .map_err(|error| ManagementError::Unreachable(format!("{base}: {error}")))?;
            url.path_segments_mut()
                .map_err(|()| ManagementError::Unreachable(format!("{base}: not a base URL")))?
                .extend(["v1", "models", model.trim()]);
            let request = ManagementRequest::get(url)
                .header("x-api-key", api_key.expose())
                .header("anthropic-version", ANTHROPIC_VERSION);
            Ok(parse_anthropic_model(&fetch_json(http, request).await?))
        }
        ModelProbe::OllamaShow => {
            let request = ManagementRequest::post_json(
                format!("{base}/api/show"),
                &json!({ "model": model.trim() }),
            )
            .optional_bearer(api_key);
            Ok(parse_ollama_show(&fetch_json(http, request).await?))
        }
        ModelProbe::OpenAiCompatModels => {
            let request = ManagementRequest::get(format!("{base}/models")).optional_bearer(api_key);
            Ok(parse_compatible_models(
                &fetch_json(http, request).await?,
                model.trim(),
            ))
        }
    }
}

/// `GET /api/tags` on an Ollama daemon: the models ready to use there (pulled locally, or
/// registered `*-cloud` models), sorted. `api_key` is the daemon's (empty: none), sent the way
/// the chat transport sends it.
pub async fn list_ollama_models(
    http: &SharedHttpClient,
    base_url: Option<&str>,
    api_key: &ApiKey,
) -> Result<Vec<String>, ManagementError> {
    let base = ProviderKind::Ollama.api_base(base_url);
    let request = ManagementRequest::get(format!("{base}/api/tags")).optional_bearer(api_key);
    let value = fetch_json(http, request).await?;
    Ok(parse_tags(&value))
}

/// The Models API record: `max_input_tokens`, `max_tokens`, and the capability tree, whose every
/// leaf is `{"supported": bool}` (a missing leaf reads as unsupported). A model that supports
/// both thinking forms takes the adaptive one.
fn parse_anthropic_model(value: &Value) -> ModelFacts {
    let supported = |path: &str| {
        value
            .pointer(&format!("/capabilities/{path}/supported"))
            .and_then(Value::as_bool)
    };
    let tokens = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_u64)
            .filter(|tokens| *tokens > 0)
            .map(|tokens| u32::try_from(tokens).unwrap_or(u32::MAX))
    };
    let thinking = if supported("thinking/types/adaptive") == Some(true) {
        Some(ThinkingControl::Adaptive)
    } else if supported("thinking/types/enabled") == Some(true) {
        Some(ThinkingControl::Budget)
    } else {
        None
    };
    let effort_levels = supported("effort").map(|effort| {
        ReasoningEffort::ALL
            .into_iter()
            .filter(|level| {
                effort && supported(&format!("effort/{}", level.as_str())) == Some(true)
            })
            .collect()
    });
    ModelFacts {
        window: tokens("max_input_tokens"),
        max_output: tokens("max_tokens"),
        vision: supported("image_input"),
        tool_call: None,
        reasoning: supported("thinking"),
        thinking,
        effort_levels,
    }
}

/// `/api/show`: the trained context length sits in `model_info` under an architecture prefix
/// (`llama.context_length`, `qwen3.context_length`, …), and `capabilities` lists `vision`,
/// `tools`, `thinking`. Absent fields stay unknown.
fn parse_ollama_show(value: &Value) -> ModelFacts {
    let window = value
        .get("model_info")
        .and_then(Value::as_object)
        .and_then(|info| {
            info.iter()
                .find(|(key, _)| key.ends_with(".context_length"))
                .and_then(|(_, value)| value.as_u64())
        })
        .filter(|length| *length > 0)
        .map(|length| u32::try_from(length).unwrap_or(u32::MAX));
    let capabilities: Option<Vec<&str>> = value
        .get("capabilities")
        .and_then(Value::as_array)
        .map(|capabilities| capabilities.iter().filter_map(Value::as_str).collect());
    let has = |capability: &str| {
        capabilities
            .as_ref()
            .map(|capabilities| capabilities.contains(&capability))
    };
    ModelFacts {
        window,
        vision: has("vision"),
        tool_call: has("tools"),
        reasoning: has("thinking"),
        ..ModelFacts::default()
    }
}

/// A compatible server's model list (`{"data": [{"id", …}]}`): the window of the entry named
/// `model`, under whichever key the server reports it — vLLM and SGLang `max_model_len`,
/// OpenRouter and others `context_length`, LM Studio `max_context_length`. Nothing else is
/// reported consistently enough to read.
fn parse_compatible_models(value: &Value, model: &str) -> ModelFacts {
    let window = value
        .get("data")
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some(model))
        })
        .and_then(|entry| {
            ["max_model_len", "context_length", "max_context_length"]
                .into_iter()
                .find_map(|key| entry.get(key).and_then(Value::as_u64))
        })
        .filter(|tokens| *tokens > 0)
        .map(|tokens| u32::try_from(tokens).unwrap_or(u32::MAX));
    ModelFacts {
        window,
        ..ModelFacts::default()
    }
}

fn parse_tags(value: &Value) -> Vec<String> {
    let mut names: Vec<String> = value
        .get("models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model.get("name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_capabilities_become_facts() {
        let adaptive = parse_anthropic_model(&json!({
            "id": "claude-sonnet-5",
            "max_input_tokens": 1_000_000,
            "max_tokens": 128_000,
            "capabilities": {
                "image_input": { "supported": true },
                "thinking": {
                    "supported": true,
                    "types": { "enabled": { "supported": true }, "adaptive": { "supported": true } },
                },
                "effort": {
                    "supported": true,
                    "low": { "supported": true },
                    "medium": { "supported": true },
                    "high": { "supported": true },
                    "max": { "supported": true },
                },
            },
        }));
        assert_eq!(
            adaptive,
            ModelFacts {
                window: Some(1_000_000),
                max_output: Some(128_000),
                vision: Some(true),
                tool_call: None,
                reasoning: Some(true),
                thinking: Some(ThinkingControl::Adaptive),
                // `xhigh` is absent: unsupported.
                effort_levels: Some(vec![
                    ReasoningEffort::Low,
                    ReasoningEffort::Medium,
                    ReasoningEffort::High,
                    ReasoningEffort::Max,
                ]),
            }
        );

        let budget = parse_anthropic_model(&json!({
            "max_input_tokens": 200_000,
            "max_tokens": 64_000,
            "capabilities": {
                "thinking": {
                    "supported": true,
                    "types": { "enabled": { "supported": true }, "adaptive": { "supported": false } },
                },
                "effort": { "supported": false },
            },
        }));
        assert_eq!(budget.thinking, Some(ThinkingControl::Budget));
        assert_eq!(budget.effort_levels, Some(Vec::new()));

        // A record without a capability tree reports only its limits.
        let bare = parse_anthropic_model(&json!({ "max_input_tokens": 200_000, "max_tokens": 0 }));
        assert_eq!(bare.window, Some(200_000));
        assert_eq!(bare.max_output, None);
        assert_eq!(bare.thinking, None);
        assert_eq!(bare.effort_levels, None);
    }

    #[test]
    fn compatible_servers_report_the_window_they_serve() {
        let vllm = json!({"object": "list", "data": [
            {"id": "other", "max_model_len": 4_096},
            {"id": "Qwen/Qwen3-32B", "object": "model", "max_model_len": 40_960},
        ]});
        assert_eq!(
            parse_compatible_models(&vllm, "Qwen/Qwen3-32B").window,
            Some(40_960)
        );
        let router = json!({"data": [{"id": "kimi-k2", "context_length": 262_144}]});
        assert_eq!(
            parse_compatible_models(&router, "kimi-k2").window,
            Some(262_144)
        );
        assert_eq!(
            parse_compatible_models(&json!({"data": [{"id": "plain"}]}), "plain"),
            ModelFacts::default()
        );
        assert_eq!(
            parse_compatible_models(&vllm, "absent"),
            ModelFacts::default()
        );
    }

    #[test]
    fn ollama_show_becomes_facts() {
        let facts = parse_ollama_show(&json!({
            "capabilities": ["completion", "vision", "tools", "thinking"],
            "model_info": {
                "general.architecture": "qwen3vl",
                "qwen3vl.context_length": 262_144,
                "qwen3vl.embedding_length": 4096,
            },
        }));
        assert_eq!(facts.window, Some(262_144));
        assert_eq!(facts.vision, Some(true));
        assert_eq!(facts.tool_call, Some(true));
        assert_eq!(facts.reasoning, Some(true));

        let text_only = parse_ollama_show(&json!({
            "capabilities": ["completion"],
            "model_info": { "llama.context_length": 8192 },
        }));
        assert_eq!(text_only.window, Some(8192));
        assert_eq!(text_only.vision, Some(false));
        assert_eq!(text_only.tool_call, Some(false));

        // Missing fields stay unknown instead of guessed.
        assert_eq!(parse_ollama_show(&json!({})), ModelFacts::default());
    }

    #[test]
    fn tags_list_sorted() {
        let value = json!({
            "models": [
                { "name": "qwen3-vl:8b", "size": 1 },
                { "name": "gpt-oss:120b-cloud", "size": 0 },
                { "name": "gpt-oss:20b", "size": 2 },
            ],
        });
        assert_eq!(
            parse_tags(&value),
            ["gpt-oss:120b-cloud", "gpt-oss:20b", "qwen3-vl:8b"]
        );
        assert!(parse_tags(&json!({})).is_empty());
    }

    #[tokio::test]
    async fn ollama_management_calls_carry_the_key_like_chat() {
        use axum::http::HeaderMap;
        use axum::routing::{get, post};

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = |seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>, reply: Value| {
            move |headers: HeaderMap| async move {
                seen.lock().unwrap().push(
                    headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_owned(),
                );
                axum::Json(reply)
            }
        };
        let app = axum::Router::new()
            .route(
                "/api/show",
                post(record(seen.clone(), json!({ "capabilities": ["vision"] }))),
            )
            .route(
                "/api/tags",
                get(record(
                    seen.clone(),
                    json!({ "models": [{ "name": "qwen3" }] }),
                )),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let http = SharedHttpClient::reqwest();
        let key = ApiKey::from("secret");
        let facts = probe_model(&http, ProviderKind::Ollama, Some(&base), &key, "qwen3")
            .await
            .unwrap();
        assert_eq!(facts.vision, Some(true));
        let models = list_ollama_models(&http, Some(&base), &key).await.unwrap();
        assert_eq!(models, ["qwen3"]);
        // A daemon without a key gets no header at all.
        list_ollama_models(&http, Some(&base), &ApiKey::default())
            .await
            .unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            ["Bearer secret", "Bearer secret", ""]
        );
    }

    #[tokio::test]
    async fn providers_without_a_probe_report_nothing() {
        let facts = probe_model(
            &SharedHttpClient::reqwest(),
            ProviderKind::Deepseek,
            None,
            &ApiKey::from("key"),
            "deepseek-v4-pro",
        )
        .await
        .unwrap();
        assert_eq!(facts, ModelFacts::default());
    }
}
