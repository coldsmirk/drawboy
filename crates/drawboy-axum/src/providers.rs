//! The provider configuration suite (PROTOCOL.md §7.4): several providers side by side, one
//! active, resolved from the store at every use.

use std::time::Instant;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use drawboy::{
    ProviderKind, list_chat_models, list_ollama_models, probe_ollama_model, probe_provider,
    refresh_model_catalog, resolve_model,
};
use serde_json::{Value, json};

use crate::config::{build_config, effective_config, store_error_response, unknown_provider};
use crate::ports::{ProviderRecord, ProviderUpdate};
use crate::{Assistant, AssistantInner};

/// Feature probe: `GET /status`. Clients show the chat surface only when enabled; the model
/// name is display metadata (the key never leaves the process).
pub(crate) async fn status(State(assistant): State<Assistant>) -> Response {
    match effective_config(&assistant.inner).await {
        Ok(Some(config)) => {
            let resolved = config.resolved_model();
            Json(json!({
                "enabled": true,
                "provider": config.kind.id(),
                "model": config.model,
                "vision": resolved.supports_vision,
                "context_window": resolved.window,
            }))
            .into_response()
        }
        Ok(None) => Json(json!({
            "enabled": false,
            "provider": Value::Null,
            "model": Value::Null,
            "vision": false,
            "context_window": Value::Null,
        }))
        .into_response(),
        Err(error) => store_error_response(error),
    }
}

/// The static provider catalog the settings form renders from — server truth, so a client can
/// never offer a provider this build doesn't speak.
fn provider_catalog() -> Value {
    Value::Array(
        ProviderKind::ALL
            .iter()
            .map(|kind| {
                json!({
                    "id": kind.id(),
                    "label": kind.label(),
                    "default_model": kind.default_model(),
                    "requires_api_key": kind.requires_api_key(),
                    "default_context_window": kind.profile().default_context_window,
                    // Clients offer a live model list / probe UI only where one exists.
                    "probes_local_instance": kind.profile().probes_local_instance,
                })
            })
            .collect(),
    )
}

/// One stored provider row, redacted for the wire: the key never leaves the process — reads
/// carry only `has_api_key`.
fn provider_view(record: &ProviderRecord) -> Value {
    json!({
        "provider": record.provider,
        "model": record.model,
        "base_url": record.base_url,
        "context_window": record.context_window,
        "vision": record.vision,
        "has_api_key": !record.api_key.trim().is_empty(),
    })
}

/// The whole assistant configuration as settings surfaces read it: the provider catalog, the
/// global toggle, which provider is active, and every configured provider's redacted view keyed
/// by id. `source` says where it comes from — `database` once anything is saved, `environment`
/// while only the env bootstrap applies, `null` on a fresh install. Every config mutation
/// returns this same shape so the client refreshes in one round-trip.
async fn config_response(inner: &AssistantInner) -> Response {
    let providers = match inner.providers.list().await {
        Ok(rows) => rows,
        Err(error) => return store_error_response(error),
    };
    let state = match inner.providers.state().await {
        Ok(state) => state,
        Err(error) => return store_error_response(error),
    };

    let body = match state {
        Some(state) => {
            let configs = providers
                .iter()
                .map(|record| (record.provider.clone(), provider_view(record)))
                .collect::<serde_json::Map<_, _>>();
            json!({
                "providers": provider_catalog(),
                "source": "database",
                "enabled": state.enabled,
                "active": state.active_provider,
                "configs": Value::Object(configs),
            })
        }
        // No saved state: the env bootstrap (if any) shows as a single active provider the
        // operator can adopt by saving over it.
        None => match &inner.env_bootstrap {
            Some(env) => {
                let id = env.kind.id();
                let mut configs = serde_json::Map::new();
                configs.insert(
                    id.to_owned(),
                    json!({
                        "provider": id,
                        "model": env.model,
                        "base_url": env.base_url.as_deref().unwrap_or(""),
                        "context_window": env.context_window,
                        "vision": env.declared_vision,
                        "has_api_key": !env.api_key.is_empty(),
                    }),
                );
                json!({
                    "providers": provider_catalog(),
                    "source": "environment",
                    "enabled": true,
                    "active": id,
                    "configs": Value::Object(configs),
                })
            }
            None => json!({
                "providers": provider_catalog(),
                "source": Value::Null,
                "enabled": false,
                "active": Value::Null,
                "configs": Value::Object(serde_json::Map::new()),
            }),
        },
    };
    Json(body).into_response()
}

/// `GET /config`.
pub(crate) async fn get_config(State(assistant): State<Assistant>) -> Response {
    config_response(&assistant.inner).await
}

/// The `PUT /config` / `POST /config/test` body: one provider's configuration. `api_key` is
/// three-valued: absent keeps the stored key (the client never sees it), `""` clears it on save
/// (falls back to the stored key on test), any other value sets it. The global toggle and
/// active-provider pointer are separate — see [`put_state`].
#[derive(serde::Deserialize)]
pub(crate) struct ConfigRequest {
    provider: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    context_window: Option<i32>,
    #[serde(default)]
    vision: bool,
}

/// Save one provider's configuration: `PUT /config`. A save is a draft — no key is required
/// (the provider only needs one to become *active*, enforced by [`put_state`]). Takes effect on
/// the next turn on every replica — the effective config is read from the store per use, never
/// cached. Returns the whole [`config_response`] so the client refreshes in one round-trip.
pub(crate) async fn put_config(
    State(assistant): State<Assistant>,
    Json(request): Json<ConfigRequest>,
) -> Response {
    let inner = &assistant.inner;
    let Some(kind) = ProviderKind::from_id(&request.provider) else {
        return unknown_provider(&request.provider);
    };
    if let Some(window) = request.context_window
        && window <= 0
    {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "context_window must be a positive integer of tokens" })),
        )
            .into_response();
    }

    match inner
        .providers
        .put(
            // The canonical lowercase id, whatever the request's casing.
            kind.id(),
            ProviderUpdate {
                api_key: request.api_key.map(|key| key.trim().to_owned()),
                model: request.model.trim().to_owned(),
                base_url: request.base_url.trim().trim_end_matches('/').to_owned(),
                context_window: request.context_window,
                vision: request.vision,
            },
        )
        .await
    {
        Ok(_) => config_response(inner).await,
        Err(error) => store_error_response(error),
    }
}

/// The `PUT /config/state` body: the global toggle and the active-provider pointer. Both
/// optional — a settings page's master switch sends only `enabled`, a chat-side switcher sends
/// only `active`.
#[derive(serde::Deserialize)]
pub(crate) struct StateRequest {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    active: Option<String>,
}

/// `PUT /config/state`. Switching the active provider requires it to be configured and usable
/// (a key, where the provider needs one) so a switch can never silently leave the next turn
/// with nothing to talk to. Returns the whole [`config_response`].
pub(crate) async fn put_state(
    State(assistant): State<Assistant>,
    Json(request): Json<StateRequest>,
) -> Response {
    let inner = &assistant.inner;
    if let Some(active) = request.active.as_deref() {
        let Some(kind) = ProviderKind::from_id(active) else {
            return unknown_provider(active);
        };
        match inner.providers.get(kind.id()).await {
            Ok(Some(record)) => {
                if record.api_key.trim().is_empty() && kind.requires_api_key() {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({
                            "error": format!("provider '{}' has no API key configured", kind.id()),
                        })),
                    )
                        .into_response();
                }
            }
            Ok(None) => {
                return (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "error": format!("provider '{}' is not configured", kind.id()),
                    })),
                )
                    .into_response();
            }
            Err(error) => return store_error_response(error),
        }
        if let Err(error) = inner.providers.set_active(Some(kind.id())).await {
            return store_error_response(error);
        }
    }

    if let Some(enabled) = request.enabled
        && let Err(error) = inner.providers.set_enabled(enabled).await
    {
        return store_error_response(error);
    }

    config_response(inner).await
}

/// `DELETE /config/provider/{provider}`. If it was the active one, the store implementation
/// clears the pointer. Returns the whole [`config_response`].
pub(crate) async fn delete_provider(
    State(assistant): State<Assistant>,
    Path(provider): Path<String>,
) -> Response {
    let inner = &assistant.inner;
    let Some(kind) = ProviderKind::from_id(&provider) else {
        return unknown_provider(&provider);
    };
    match inner.providers.delete(kind.id()).await {
        Ok(_) => config_response(inner).await,
        Err(error) => store_error_response(error),
    }
}

/// `POST /config/test` — probe a (possibly unsaved) configuration end to end: one minimal
/// completion against the real provider. Reachability and credential problems are *results*
/// (`{ok: false, error}`), never HTTP errors; a blank or absent `api_key` falls back to the
/// stored key so a saved secret can be re-tested without re-entering it.
pub(crate) async fn test_config(
    State(assistant): State<Assistant>,
    Json(request): Json<ConfigRequest>,
) -> Response {
    let inner = &assistant.inner;
    let Some(kind) = ProviderKind::from_id(&request.provider) else {
        return unknown_provider(&request.provider);
    };

    let api_key = match request.api_key.as_deref().map(str::trim) {
        Some(key) if !key.is_empty() => key.to_owned(),
        _ => match inner.providers.get(kind.id()).await {
            Ok(record) => record.map(|record| record.api_key).unwrap_or_default(),
            Err(error) => return store_error_response(error),
        },
    };
    if api_key.trim().is_empty() && kind.requires_api_key() {
        return Json(json!({
            "ok": false,
            "error": format!("provider '{}' requires an API key", kind.id()),
        }))
        .into_response();
    }

    let config = build_config(
        kind,
        api_key,
        &request.model,
        &request.base_url,
        request.context_window,
        request.vision,
    );
    let started = Instant::now();
    match probe_provider(&config, &inner.lexicon).await {
        Ok(()) => Json(json!({
            "ok": true,
            "latency_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        }))
        .into_response(),
        Err(error) => Json(json!({ "ok": false, "error": error.to_string() })).into_response(),
    }
}

/// The `POST /config/resolve` / `POST /config/models` body: the draft combination a settings
/// page is editing (possibly unsaved). `api_key` is consumed by the model listing only (blank
/// falls back to the stored key); resolution needs no credential.
#[derive(serde::Deserialize)]
pub(crate) struct ResolveRequest {
    provider: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
}

impl ResolveRequest {
    fn base_url(&self) -> Option<&str> {
        let url = self.base_url.trim();
        (!url.is_empty()).then_some(url)
    }

    fn api_key(&self) -> Option<&str> {
        let key = self.api_key.as_deref().map(str::trim)?;
        (!key.is_empty()).then_some(key)
    }
}

/// `POST /config/resolve` — live-resolve a draft provider/model/endpoint combination's context
/// window and image-input capability. Ollama measures against the daemon (`/api/show`, source
/// `probed`), falling back to the model data when the probe fails; other providers read the
/// data. Echoes the `model` actually resolved (a blank one means the provider's flagship — the
/// settings page displays what will really be sent rather than re-deriving that rule). The
/// stored manual window is deliberately not applied: the settings page needs the model's own
/// ceiling as its slider maximum.
pub(crate) async fn resolve_config(Json(request): Json<ResolveRequest>) -> Response {
    let Some(kind) = ProviderKind::from_id(&request.provider) else {
        return unknown_provider(&request.provider);
    };
    // Cheap no-op when fresh: keeps "released this week" models resolving while settings are
    // being edited.
    refresh_model_catalog().await;
    let model = request.model.trim();
    let model = if model.is_empty() {
        kind.default_model()
    } else {
        model
    };

    if kind.profile().probes_local_instance
        && let Ok(probed) = probe_ollama_model(request.base_url(), model).await
        && let Some(window) = probed.context_length
    {
        return Json(json!({
            "model": model,
            "window": window,
            "supports_vision": probed.supports_vision,
            "source": "probed",
        }))
        .into_response();
    }

    let resolved = resolve_model(kind, model, None, false);
    Json(json!({
        "model": model,
        "window": resolved.window,
        "supports_vision": resolved.supports_vision,
        "source": resolved.source,
    }))
    .into_response()
}

/// `POST /config/models` — the models the draft configuration should offer. Ollama reads the
/// local daemon's catalog (`/api/tags`, verbatim — local tags are the operator's own naming).
/// Cloud providers: with a key (the draft's, or the stored one for this same provider) the
/// vendor's official models endpoint is the ground truth (`source: "provider"`); without one —
/// or when the endpoint fails — the models.dev catalog serves (`source: "catalog"`), so the
/// picker always has data. Either way the listing is curated server-side to the latest chat
/// model of each family and enriched with catalog metadata. A totally empty outcome is a result
/// (`{"models": null, "error"}`), not an HTTP error — clients degrade to free-text model input.
pub(crate) async fn list_models(
    State(assistant): State<Assistant>,
    Json(request): Json<ResolveRequest>,
) -> Response {
    let inner = &assistant.inner;
    let Some(kind) = ProviderKind::from_id(&request.provider) else {
        return unknown_provider(&request.provider);
    };
    if kind.profile().probes_local_instance {
        return match list_ollama_models(request.base_url()).await {
            Ok(models) => Json(json!({
                "models": models.into_iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
                "source": "provider",
            }))
            .into_response(),
            Err(error) => Json(json!({ "models": Value::Null, "error": error })).into_response(),
        };
    }
    refresh_model_catalog().await;

    // The stored key comes from this provider's own row — a draft that switched vendors reads a
    // different row, so another vendor's credential can never leak into the request.
    let api_key = match request.api_key() {
        Some(key) => key.to_owned(),
        None => match inner.providers.get(kind.id()).await {
            Ok(record) => record
                .map(|record| record.api_key.trim().to_owned())
                .unwrap_or_default(),
            Err(error) => return store_error_response(error),
        },
    };

    match list_chat_models(kind, request.base_url(), &api_key).await {
        Ok(listing) => Json(json!({
            "models": listing.models,
            "source": listing.source,
        }))
        .into_response(),
        Err(error) => Json(json!({ "models": Value::Null, "error": error })).into_response(),
    }
}
