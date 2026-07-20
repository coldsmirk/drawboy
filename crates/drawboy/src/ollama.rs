//! Probing an Ollama instance: list its ready-to-use models (`/api/tags`, including registered
//! cloud models) and measure one model's capabilities (`/api/show`: trained context length,
//! whether vision is supported).
//!
//! Only the instance truly knows this — LiteLLM's table is sparse and stale for ollama entries —
//! so the settings page trusts the probe and stores its measurements (the window under
//! [`crate::provider::WindowOverride::Replace`], vision as the declared flag), with the model
//! table as a fallback only when the probe fails.

use std::time::Duration;

use serde_json::Value;

const DEFAULT_BASE_URL: &str = "http://localhost:11434";
/// Short timeouts so the settings page does not hang when the daemon is not running.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// One model's measured capabilities.
#[derive(Debug, Clone, Copy)]
pub struct ProbedModel {
    /// The model's trained context length (`None` when `model_info` is missing).
    pub context_length: Option<u32>,
    pub supports_vision: bool,
}

fn normalize_base(base_url: Option<&str>) -> String {
    base_url
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(DEFAULT_BASE_URL)
        .trim_end_matches('/')
        .to_string()
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| format!("failed to initialize HTTP client: {error}"))
}

/// `GET /api/tags` → model names ready to use on the instance (locally pulled and registered
/// cloud `*-cloud` models), sorted.
pub async fn list_ollama_models(base_url: Option<&str>) -> Result<Vec<String>, String> {
    let url = format!("{}/api/tags", normalize_base(base_url));
    let value: Value = http_client()?
        .get(&url)
        .send()
        .await
        .map_err(|error| format!("failed to connect to Ollama: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Ollama returned an error response: {error}"))?
        .json()
        .await
        .map_err(|error| format!("failed to parse Ollama response: {error}"))?;
    Ok(parse_tags(&value))
}

/// `POST /api/show` → the model's trained context and capabilities; errors such as a nonexistent
/// model are returned as-is.
pub async fn probe_ollama_model(
    base_url: Option<&str>,
    model: &str,
) -> Result<ProbedModel, String> {
    let url = format!("{}/api/show", normalize_base(base_url));
    let value: Value = http_client()?
        .post(&url)
        .json(&serde_json::json!({ "model": model }))
        .send()
        .await
        .map_err(|error| format!("failed to connect to Ollama: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Ollama returned an error response: {error}"))?
        .json()
        .await
        .map_err(|error| format!("failed to parse Ollama response: {error}"))?;
    Ok(parse_show(&value))
}

fn parse_tags(value: &Value) -> Vec<String> {
    let mut names: Vec<String> = value
        .get("models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// The context-length key in `model_info` carries an architecture prefix (e.g.
/// `llama.context_length` / `qwen3.context_length`), so scan by suffix; `"vision"` in
/// `capabilities` means image input is supported.
fn parse_show(value: &Value) -> ProbedModel {
    let context_length = value
        .get("model_info")
        .and_then(Value::as_object)
        .and_then(|info| {
            info.iter()
                .find(|(key, _)| key.ends_with(".context_length"))
                .and_then(|(_, value)| value.as_u64())
        })
        .map(|length| u32::try_from(length).unwrap_or(u32::MAX))
        .filter(|length| *length > 0);
    let supports_vision = value
        .get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|caps| caps.iter().any(|cap| cap.as_str() == Some("vision")));
    ProbedModel {
        context_length,
        supports_vision,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_tags_sorted() {
        let value = json!({
            "models": [
                { "name": "qwen3-vl:8b", "size": 1 },
                { "name": "gpt-oss:120b-cloud", "size": 0 },
                { "name": "gpt-oss:20b", "size": 2 }
            ]
        });
        assert_eq!(
            parse_tags(&value),
            vec!["gpt-oss:120b-cloud", "gpt-oss:20b", "qwen3-vl:8b"]
        );
        assert!(parse_tags(&json!({})).is_empty());
    }

    #[test]
    fn parses_show_context_and_vision() {
        let value = json!({
            "capabilities": ["completion", "vision", "tools"],
            "model_info": {
                "general.architecture": "qwen3vl",
                "qwen3vl.context_length": 262_144,
                "qwen3vl.embedding_length": 4096
            }
        });
        let probed = parse_show(&value);
        assert_eq!(probed.context_length, Some(262_144));
        assert!(probed.supports_vision);

        let text_only = parse_show(&json!({
            "capabilities": ["completion"],
            "model_info": { "llama.context_length": 8192 }
        }));
        assert_eq!(text_only.context_length, Some(8192));
        assert!(!text_only.supports_vision);

        // Do not guess when fields are missing.
        let empty = parse_show(&json!({}));
        assert_eq!(empty.context_length, None);
        assert!(!empty.supports_vision);
    }

    #[test]
    fn normalizes_base_url() {
        assert_eq!(normalize_base(None), "http://localhost:11434");
        assert_eq!(normalize_base(Some("  ")), "http://localhost:11434");
        assert_eq!(
            normalize_base(Some("http://nas:11434/")),
            "http://nas:11434"
        );
    }
}
