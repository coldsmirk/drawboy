//! Effective-configuration resolution: which provider answers right now.
//!
//! **Configuration is runtime state, not boot state**: provider rows and the enabled/active
//! pointer live in the [`ProviderStore`](crate::ProviderStore); the effective config is
//! resolved from it at every use — deliberately uncached, so replicas can never disagree and a
//! settings save needs no propagation. The env bootstrap applies only while no state row
//! exists (fresh installs).

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use drawboy::{AssistantConfig, ProviderKind};
use serde_json::json;

use crate::ports::ProviderRecord;
use crate::{AssistantInner, StoreError};

/// The assistant configuration in effect right now: the stored state is authoritative once it
/// exists (a disabled toggle, an unset active provider, or an unusable active provider all →
/// `None`); with no state row at all, the env bootstrap applies.
pub(crate) async fn effective_config(
    inner: &AssistantInner,
) -> Result<Option<AssistantConfig>, StoreError> {
    let Some(state) = inner.providers.state().await? else {
        return Ok(inner.env_bootstrap.clone());
    };
    if !state.enabled {
        return Ok(None);
    }
    let Some(provider) = state.active_provider else {
        return Ok(None);
    };
    let Some(record) = inner.providers.get(&provider).await? else {
        tracing::warn!(
            provider = %provider,
            "active assistant provider has no stored configuration; the assistant stays disabled"
        );
        return Ok(None);
    };
    Ok(config_from_record(&record))
}

/// Interpret one stored provider row, or `None` when it doesn't yield a usable provider (an id
/// this build doesn't know, or a missing required key). Unusable states are logged — an active
/// provider that silently does nothing is the failure mode to avoid.
pub(crate) fn config_from_record(record: &ProviderRecord) -> Option<AssistantConfig> {
    let Some(kind) = ProviderKind::from_id(&record.provider) else {
        tracing::warn!(
            provider = %record.provider,
            "stored assistant provider is unknown to this build; the assistant stays disabled"
        );
        return None;
    };
    let api_key = record.api_key.trim();
    if api_key.is_empty() && kind.requires_api_key() {
        tracing::warn!(
            provider = kind.id(),
            "stored assistant config has no API key; the assistant stays disabled"
        );
        return None;
    }
    Some(build_config(
        kind,
        api_key.to_owned(),
        &record.model,
        &record.base_url,
        record.context_window,
        record.vision,
    ))
}

/// Assemble an [`AssistantConfig`] from its parts, applying the empty-means-default conventions
/// (blank model → the provider's flagship, blank base URL → the provider's endpoint).
pub(crate) fn build_config(
    kind: ProviderKind,
    api_key: String,
    model: &str,
    base_url: &str,
    context_window: Option<i32>,
    vision: bool,
) -> AssistantConfig {
    let model = model.trim();
    let base_url = base_url.trim();
    AssistantConfig {
        kind,
        api_key,
        model: if model.is_empty() {
            kind.default_model().to_owned()
        } else {
            model.to_owned()
        },
        base_url: if base_url.is_empty() {
            None
        } else {
            Some(base_url.trim_end_matches('/').to_owned())
        },
        context_window: context_window
            .and_then(|window| u32::try_from(window).ok())
            .filter(|window| *window > 0),
        declared_vision: vision,
    }
}

/// One store failure as the conventional 500 response.
pub(crate) fn store_error_response(error: StoreError) -> Response {
    tracing::error!(%error, "assistant store operation failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": "storage is temporarily unavailable" })),
    )
        .into_response()
}

pub(crate) fn unknown_provider(provider: &str) -> Response {
    let known = ProviderKind::ALL
        .iter()
        .map(|kind| kind.id())
        .collect::<Vec<_>>()
        .join(", ");
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(
            json!({ "error": format!("unknown provider '{provider}' (expected one of: {known})") }),
        ),
    )
        .into_response()
}
