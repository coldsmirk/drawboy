//! The operator's side (PROTOCOL.md §7.5–7.6): the providers an operator manages, and durable
//! memory — each its own routes, mounted where the assistant has it. The host mounts
//! [`crate::admin_router`] behind its own operator authorization.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use drawboy::MemorySettings;
use drawboy_host::{MemoryDraft, MemoryService, ProviderService};

use crate::dto::{
    ConfigBody, MemoryBody, MemoryEditBody, MemoryList, MemoryParams, ModelsBody, NewMemoryBody,
    OfferBody, ProviderBody, ResolvedBody, StateBody, TestBody,
};
use crate::error::{ApiError, Body, Params};

/// The providers an operator manages, and the models offered to users.
pub(crate) fn provider_routes(providers: ProviderService) -> Router {
    Router::new()
        .route("/config", get(config))
        .route("/config/state", put(set_state))
        .route("/config/offered", put(offer_models))
        .route(
            "/config/providers/{id}",
            put(save_provider).delete(delete_provider),
        )
        .route("/config/test", post(test_provider))
        .route("/config/resolve", post(resolve_model))
        .route("/config/models", post(list_models))
        .with_state(providers)
}

/// Durable memory: its policy and its entries.
pub(crate) fn memory_routes(memory: MemoryService) -> Router {
    Router::new()
        .route("/memory/policy", get(policy).put(put_policy))
        .route("/memories", get(memories).post(create_memory))
        .route("/memories/{id}", put(update_memory).delete(delete_memory))
        .with_state(memory)
}

/// `GET /config`.
async fn config(State(providers): State<ProviderService>) -> Result<Json<ConfigBody>, ApiError> {
    let overview = providers.overview().await?;
    Ok(Json(ConfigBody::new(overview, None)))
}

/// `PUT /config/providers/{id}`: save one provider, new or stored (the model's facts are measured
/// with it).
async fn save_provider(
    State(providers): State<ProviderService>,
    Path(id): Path<String>,
    Body(body): Body<ProviderBody>,
) -> Result<Json<ConfigBody>, ApiError> {
    if body.id.is_some() {
        return Err(ApiError::invalid(
            "a saved provider is named by its address, not in its body",
        ));
    }
    let saved = providers.save(&id, body.draft()?).await?;
    Ok(Json(ConfigBody::new(saved.overview, saved.probe_error)))
}

/// `PUT /config/offered`: the models offered to users beside the default (each one's facts are
/// measured with it).
async fn offer_models(
    State(providers): State<ProviderService>,
    Body(body): Body<OfferBody>,
) -> Result<Json<ConfigBody>, ApiError> {
    let saved = providers.offer(body.drafts()).await?;
    Ok(Json(ConfigBody::new(saved.overview, saved.probe_error)))
}

/// `PUT /config/state`: the switch and the active provider.
async fn set_state(
    State(providers): State<ProviderService>,
    Body(body): Body<StateBody>,
) -> Result<Json<ConfigBody>, ApiError> {
    let overview = providers
        .set_state(body.enabled, body.active.as_deref())
        .await?;
    Ok(Json(ConfigBody::new(overview, None)))
}

/// `DELETE /config/providers/{id}`.
async fn delete_provider(
    State(providers): State<ProviderService>,
    Path(id): Path<String>,
) -> Result<Json<ConfigBody>, ApiError> {
    let overview = providers.delete(&id).await?;
    Ok(Json(ConfigBody::new(overview, None)))
}

/// `POST /config/test`: one real completion against the (possibly unsaved) configuration.
async fn test_provider(
    State(providers): State<ProviderService>,
    Body(mut body): Body<ProviderBody>,
) -> Result<Json<TestBody>, ApiError> {
    let (stored, draft) = (body.id.take(), body.draft()?);
    let test = providers.test(stored.as_deref(), &draft).await?;
    Ok(Json(test.into()))
}

/// `POST /config/resolve`: what the configuration's model resolves to.
async fn resolve_model(
    State(providers): State<ProviderService>,
    Body(mut body): Body<ProviderBody>,
) -> Result<Json<ResolvedBody>, ApiError> {
    let (stored, draft) = (body.id.take(), body.draft()?);
    let resolved = providers.resolve(stored.as_deref(), &draft).await?;
    Ok(Json(ResolvedBody {
        model: resolved.model,
        profile: resolved.profile,
    }))
}

/// `POST /config/models`: the models the configuration could use.
async fn list_models(
    State(providers): State<ProviderService>,
    Body(mut body): Body<ProviderBody>,
) -> Result<Json<ModelsBody>, ApiError> {
    let (stored, draft) = (body.id.take(), body.draft()?);
    Ok(Json(
        match providers.models(stored.as_deref(), &draft).await {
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
async fn policy(State(memory): State<MemoryService>) -> Result<Json<MemorySettings>, ApiError> {
    Ok(Json(memory.policy().await?))
}

/// `PUT /memory/policy`: validated, never clamped.
async fn put_policy(
    State(memory): State<MemoryService>,
    Body(policy): Body<MemorySettings>,
) -> Result<Json<MemorySettings>, ApiError> {
    Ok(Json(memory.put_policy(policy).await?))
}

/// `GET /memories?scope&scope_key`: every entry, disabled included.
async fn memories(
    State(memory): State<MemoryService>,
    Params(params): Params<MemoryParams>,
) -> Result<Json<MemoryList>, ApiError> {
    let records = memory
        .list(params.scope, params.scope_key.as_deref())
        .await?;
    Ok(Json(MemoryList {
        memories: records.into_iter().map(Into::into).collect(),
    }))
}

/// `POST /memories`: an operator's entry.
async fn create_memory(
    State(memory): State<MemoryService>,
    Body(body): Body<NewMemoryBody>,
) -> Result<(StatusCode, Json<MemoryBody>), ApiError> {
    let mut draft = MemoryDraft::global(body.kind, body.content);
    draft.scope = body.scope;
    draft.scope_key = body.scope_key;
    let record = memory.create(draft).await?;
    Ok((StatusCode::CREATED, Json(record.into())))
}

/// `PUT /memories/{id}`: kind, content, and the disabled switch.
async fn update_memory(
    State(memory): State<MemoryService>,
    Path(id): Path<String>,
    Body(body): Body<MemoryEditBody>,
) -> Result<Json<MemoryBody>, ApiError> {
    let record = memory
        .update(&id, body.kind, &body.content, body.disabled)
        .await?;
    Ok(Json(record.into()))
}

/// `DELETE /memories/{id}`: the hard delete.
async fn delete_memory(
    State(memory): State<MemoryService>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    if memory.delete(&id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("no such memory entry"))
    }
}
