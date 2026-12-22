//! The provider management calls drawboy makes itself, outside rig: model listings
//! ([`crate::list_chat_models`], [`crate::list_ollama_models`]) and model probes
//! ([`crate::probe_model`]). They ride the host's HTTP client ([`SharedHttpClient`]) — one
//! connection pool, one proxy and TLS policy — under a short per-request budget: a settings page
//! must not hang on an unreachable endpoint.

use std::time::Duration;

use bytes::Bytes;
use serde_json::Value;

use crate::api_key::ApiKey;
use crate::http_client::{HttpError, SharedHttpClient, read_body};

/// The budget of one management request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The longest provider error body a failure keeps.
const DETAIL_CHARS: usize = 300;

/// Why a provider management call failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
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

/// A management request as drawboy builds it: its method, URL, headers and body.
pub(crate) struct ManagementRequest {
    head: http::request::Builder,
    body: Bytes,
}

impl ManagementRequest {
    pub(crate) fn get(url: impl AsRef<str>) -> Self {
        Self {
            head: http::Request::get(url.as_ref()),
            body: Bytes::new(),
        }
    }

    pub(crate) fn post_json(url: impl AsRef<str>, body: &Value) -> Self {
        Self {
            head: http::Request::post(url.as_ref())
                .header(http::header::CONTENT_TYPE, "application/json"),
            body: Bytes::from(body.to_string()),
        }
    }

    pub(crate) fn header(self, name: &'static str, value: &str) -> Self {
        Self {
            head: self.head.header(name, value),
            ..self
        }
    }

    pub(crate) fn bearer(self, api_key: &ApiKey) -> Self {
        Self {
            head: self.head.header(
                http::header::AUTHORIZATION,
                format!("Bearer {}", api_key.expose()),
            ),
            ..self
        }
    }

    /// A server that may sit behind authentication (a remote Ollama daemon, a proxy, a gateway,
    /// a self-hosted model server) takes the key as a bearer token when there is one — on its
    /// management routes as on chat.
    pub(crate) fn optional_bearer(self, api_key: &ApiKey) -> Self {
        if api_key.is_empty() {
            self
        } else {
            self.bearer(api_key)
        }
    }
}

/// Send `request` under the management budget and read its JSON body.
pub(crate) async fn fetch_json(
    http: &SharedHttpClient,
    request: ManagementRequest,
) -> Result<Value, ManagementError> {
    serde_json::from_str(&fetch_text(http, request, REQUEST_TIMEOUT).await?)
        .map_err(|error| ManagementError::Malformed(error.to_string()))
}

/// Send `request` and read its body as text, all within `budget`.
pub(crate) async fn fetch_text(
    http: &SharedHttpClient,
    request: ManagementRequest,
    budget: Duration,
) -> Result<String, ManagementError> {
    let request = request
        .head
        .body(request.body)
        .map_err(|error| ManagementError::Unreachable(error.to_string()))?;
    let exchange = async {
        let (head, body) = http.send(request).await?.into_parts();
        Ok::<_, HttpError>((head.status, read_body(body).await?))
    };
    let (status, body) = tokio::time::timeout(budget, exchange)
        .await
        .map_err(|_| {
            ManagementError::Unreachable(format!("no answer within {} s", budget.as_secs()))
        })?
        .map_err(|error| ManagementError::Unreachable(error.to_string()))?;
    let body = String::from_utf8_lossy(&body);
    if !status.is_success() {
        return Err(ManagementError::Refused {
            status: status.as_u16(),
            detail: body.chars().take(DETAIL_CHARS).collect(),
        });
    }
    Ok(body.into_owned())
}
