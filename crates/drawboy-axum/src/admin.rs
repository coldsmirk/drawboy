//! The operator's side (PROTOCOL.md §7.4–7.5): provider configuration and durable memory. The
//! host mounts [`crate::admin_router`] behind its own operator authorization.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use drawboy::MemorySettings;
use drawboy_host::{Assistant, MemoryDraft};

use crate::dto::{
    ConfigBody, MemoryBody, MemoryEditBody, MemoryList, MemoryParams, ModelsBody, NewMemoryBody,
    OfferBody, ProviderBody, ResolvedBody, StateBody, TestBody, provider_kind,
};
use crate::error::{ApiError, Body, Params};

/// `GET /config`.
pub(crate) async fn config(
    State(assistant): State<Assistant>,
) -> Result<Json<ConfigBody>, ApiError> {
    let overview = assistant.providers().overview().await?;
    Ok(Json(ConfigBody::new(overview, None)))
}

/// `PUT /config`: save one provider's configuration (the model's facts are measured with it).
pub(crate) async fn save_provider(
    State(assistant): State<Assistant>,
    Body(body): Body<ProviderBody>,
) -> Result<Json<ConfigBody>, ApiError> {
    let saved = assistant.providers().save(body.draft()?).await?;
    Ok(Json(ConfigBody::new(saved.overview, saved.probe_error)))
}

/// `PUT /config/offered`: the models offered to users beside the default (each one's facts are
/// measured with it).
pub(crate) async fn offer_models(
    State(assistant): State<Assistant>,
    Body(body): Body<OfferBody>,
) -> Result<Json<ConfigBody>, ApiError> {
    let saved = assistant.providers().offer(body.drafts()?).await?;
    Ok(Json(ConfigBody::new(saved.overview, saved.probe_error)))
}

/// `PUT /config/state`: the switch and the active provider.
pub(crate) async fn set_state(
    State(assistant): State<Assistant>,
    Body(body): Body<StateBody>,
) -> Result<Json<ConfigBody>, ApiError> {
    let active = body.active.as_deref().map(provider_kind).transpose()?;
    let overview = assistant
        .providers()
        .set_state(body.enabled, active)
        .await?;
    Ok(Json(ConfigBody::new(overview, None)))
}

/// `DELETE /config/providers/{provider}`.
pub(crate) async fn delete_provider(
    State(assistant): State<Assistant>,
    Path(provider): Path<String>,
) -> Result<Json<ConfigBody>, ApiError> {
    let overview = assistant
        .providers()
        .delete(provider_kind(&provider)?)
        .await?;
    Ok(Json(ConfigBody::new(overview, None)))
}

/// `POST /config/test`: one real completion against the (possibly unsaved) configuration.
pub(crate) async fn test_provider(
    State(assistant): State<Assistant>,
    Body(body): Body<ProviderBody>,
) -> Result<Json<TestBody>, ApiError> {
    let test = assistant.providers().test(&body.draft()?).await?;
    Ok(Json(test.into()))
}

/// `POST /config/resolve`: what the configuration's model resolves to.
pub(crate) async fn resolve_model(
    State(assistant): State<Assistant>,
    Body(body): Body<ProviderBody>,
) -> Result<Json<ResolvedBody>, ApiError> {
    let resolved = assistant.providers().resolve(&body.draft()?).await?;
    Ok(Json(ResolvedBody {
        model: resolved.model,
        profile: resolved.profile,
    }))
}

/// `POST /config/models`: the models the configuration could use.
pub(crate) async fn list_models(
    State(assistant): State<Assistant>,
    Body(body): Body<ProviderBody>,
) -> Result<Json<ModelsBody>, ApiError> {
    Ok(Json(
        match assistant.providers().models(&body.draft()?).await {
            Ok(listing) => ModelsBody {
                models: Some(listing.models),
                source: Some(listing.source),
                error: None,
            },
            Err(error) => ModelsBody {
                models: None,
                source: None,
                error: Some(error.to_string()),
            },
        },
    ))
}

/// `GET /memory/policy`.
pub(crate) async fn policy(
    State(assistant): State<Assistant>,
) -> Result<Json<MemorySettings>, ApiError> {
    Ok(Json(assistant.memory().policy().await?))
}

/// `PUT /memory/policy`: validated, never clamped.
pub(crate) async fn put_policy(
    State(assistant): State<Assistant>,
    Body(policy): Body<MemorySettings>,
) -> Result<Json<MemorySettings>, ApiError> {
    Ok(Json(assistant.memory().put_policy(policy).await?))
}

/// `GET /memories?scope&scope_key`: every entry, disabled included.
pub(crate) async fn memories(
    State(assistant): State<Assistant>,
    Params(params): Params<MemoryParams>,
) -> Result<Json<MemoryList>, ApiError> {
    let records = assistant
        .memory()
        .list(params.scope, params.scope_key.as_deref())
        .await?;
    Ok(Json(MemoryList {
        memories: records.into_iter().map(Into::into).collect(),
    }))
}

/// `POST /memories`: an operator's entry.
pub(crate) async fn create_memory(
    State(assistant): State<Assistant>,
    Body(body): Body<NewMemoryBody>,
) -> Result<(StatusCode, Json<MemoryBody>), ApiError> {
    let record = assistant
        .memory()
        .create(MemoryDraft {
            scope: body.scope,
            scope_key: body.scope_key,
            kind: body.kind,
            content: body.content,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(record.into())))
}

/// `PUT /memories/{id}`: kind, content, and the disabled switch.
pub(crate) async fn update_memory(
    State(assistant): State<Assistant>,
    Path(id): Path<String>,
    Body(body): Body<MemoryEditBody>,
) -> Result<Json<MemoryBody>, ApiError> {
    let record = assistant
        .memory()
        .update(&id, body.kind, &body.content, body.disabled)
        .await?;
    Ok(Json(record.into()))
}

/// `DELETE /memories/{id}`: the hard delete.
pub(crate) async fn delete_memory(
    State(assistant): State<Assistant>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if assistant.memory().delete(&id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("no such memory entry"))
    }
}
