//! The provider management calls drawboy makes itself, outside rig: model listings
//! ([`crate::list_chat_models`], [`crate::list_ollama_models`]) and model probes
//! ([`crate::probe_model`]). They ride the host's HTTP client — one connection pool, one proxy
//! and TLS policy — under a short per-request budget: a settings page must not hang on an
//! unreachable endpoint.

use std::time::Duration;

use serde_json::Value;

/// The budget of one management request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest provider error body a failure keeps.
const DETAIL_CHARS: usize = 300;

/// Why a provider management call failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ManagementError {
    /// The endpoint could not be reached (connection refused, DNS, TLS, timeout).
    #[error("the provider could not be reached: {0}")]
    Unreachable(String),
    /// The endpoint answered with an error status.
    #[error("the provider refused the request (HTTP {status}): {detail}")]
    Refused { status: u16, detail: String },
    /// The answer was not the JSON the call expects.
    #[error("the provider's answer could not be read: {0}")]
    Malformed(String),
    /// The provider has no such endpoint.
    #[error("{0}")]
    Unsupported(String),
}

/// A server that may sit behind authentication (a remote Ollama daemon, a proxy, a gateway, a
/// self-hosted model server) takes the key as a bearer token when there is one — on its
/// management routes as on chat.
pub(crate) fn optional_bearer(
    request: reqwest::RequestBuilder,
    api_key: &str,
) -> reqwest::RequestBuilder {
    match api_key.trim() {
        "" => request,
        key => request.bearer_auth(key),
    }
}

/// Send `request` under the management budget and read its JSON body.
pub(crate) async fn fetch_json(request: reqwest::RequestBuilder) -> Result<Value, ManagementError> {
    serde_json::from_str(&fetch_text(request.timeout(REQUEST_TIMEOUT)).await?)
        .map_err(|error| ManagementError::Malformed(error.to_string()))
}

/// Send `request` (its budget is the caller's) and read its body as text.
pub(crate) async fn fetch_text(
    request: reqwest::RequestBuilder,
) -> Result<String, ManagementError> {
    let response = request
        .send()
        .await
        .map_err(|error| ManagementError::Unreachable(error.to_string()))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|error| ManagementError::Unreachable(error.to_string()))?;
    if !status.is_success() {
        return Err(ManagementError::Refused {
            status: status.as_u16(),
            detail: body.chars().take(DETAIL_CHARS).collect(),
        });
    }
    Ok(body)
}
