//! The chat side (PROTOCOL.md §7.1–7.3): turns, sessions, cancels, interaction answers, status.
//! Every route acts for the request's [`Caller`] and touches only its sessions.

use std::convert::Infallible;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use drawboy::InteractionAnswer;
use drawboy_host::{AnswerOutcome, Assistant, CancelOutcome, CompactRequest, DeleteOutcome};
use futures::StreamExt;
use serde_json::{Value, json};

use crate::caller::Caller;
use crate::dto::{
    CancelBody, ChatBody, CompactBody, CompactionBody, DEFAULT_PAGE, DetailParams, ListParams,
    SessionDetail, SessionList, StatusBody, decode_cursor, encode_cursor,
};
use crate::error::{ApiError, Body, Params};

/// `POST /chat`: one turn as a stream of data-only SSE frames.
pub(crate) async fn chat(
    State(assistant): State<Assistant>,
    Caller {
        principal,
        host_context,
    }: Caller,
    Body(body): Body<ChatBody>,
) -> Result<Response, ApiError> {
    let turn = assistant
        .start_turn(&principal, body.into_request(host_context))
        .await?;
    let events = turn.map(|frame| {
        Ok::<_, Infallible>(Event::default().json_data(&frame).unwrap_or_else(|error| {
            tracing::error!(%error, "a frame did not serialize");
            Event::default().comment("unserializable frame")
        }))
    });
    Ok(Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response())
}

/// `GET /sessions?limit&cursor`.
pub(crate) async fn list(
    State(assistant): State<Assistant>,
    Caller { principal, .. }: Caller,
    Params(params): Params<ListParams>,
) -> Result<Json<SessionList>, ApiError> {
    let cursor = params.cursor.as_deref().map(decode_cursor).transpose()?;
    let limit = params.limit.unwrap_or(DEFAULT_PAGE);
    let sessions = assistant
        .sessions(&principal, cursor.as_ref(), limit)
        .await?;
    let next_cursor = (sessions.len() >= limit.clamp(1, assistant.limits().max_page) as usize)
        .then(|| sessions.last().map(encode_cursor))
        .flatten();
    Ok(Json(SessionList {
        sessions: sessions.into_iter().map(Into::into).collect(),
        next_cursor,
    }))
}

/// `GET /sessions/{id}?since`.
pub(crate) async fn detail(
    State(assistant): State<Assistant>,
    Caller { principal, .. }: Caller,
    Path(id): Path<String>,
    Params(params): Params<DetailParams>,
) -> Result<Json<SessionDetail>, ApiError> {
    let view = assistant.session(&principal, &id, params.since).await?;
    Ok(Json(view.into()))
}

/// `GET /sessions/{id}/messages/{message_id}`: where a user message was recorded — how a client
/// whose send got no answer learns whether it landed.
pub(crate) async fn message(
    State(assistant): State<Assistant>,
    Caller { principal, .. }: Caller,
    Path((session_id, message_id)): Path<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    match assistant
        .message_position(&principal, &session_id, &message_id)
        .await?
    {
        Some(position) => Ok(Json(json!({ "position": position }))),
        None => Err(ApiError::not_found("the session holds no such message")),
    }
}

/// `DELETE /sessions/{id}`.
pub(crate) async fn delete(
    State(assistant): State<Assistant>,
    Caller { principal, .. }: Caller,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    match assistant.delete_session(&principal, &id).await? {
        DeleteOutcome::Deleted => Ok(StatusCode::NO_CONTENT),
        DeleteOutcome::Busy => Err(ApiError::new(
            StatusCode::CONFLICT,
            "session_busy",
            "a turn is running for this session; cancel it or wait for it to finish",
        )),
        DeleteOutcome::NotFound => Err(ApiError::not_found("no such session")),
    }
}

/// `POST /sessions/{id}/compact`, with an optional body: the model the fold is for, and the client's
/// context.
pub(crate) async fn compact(
    State(assistant): State<Assistant>,
    Caller {
        principal,
        host_context,
    }: Caller,
    Path(id): Path<String>,
    body: Option<Body<CompactBody>>,
) -> Result<Json<CompactionBody>, ApiError> {
    let mut request = CompactRequest::new(id);
    request.host_context = host_context;
    if let Some(Body(body)) = body {
        request.model = body.model;
        request.context = body.context;
    }
    Ok(Json(assistant.compact(&principal, request).await?.into()))
}

/// `POST /sessions/{id}/cancel`: stop the turn `{"message_id": …}` started, wherever it runs.
pub(crate) async fn cancel(
    State(assistant): State<Assistant>,
    Caller { principal, .. }: Caller,
    Path(id): Path<String>,
    Body(body): Body<CancelBody>,
) -> Result<Json<Value>, ApiError> {
    match assistant.cancel(&principal, &id, &body.message_id).await? {
        CancelOutcome::Requested => Ok(Json(json!({ "status": "requested" }))),
        CancelOutcome::Idle => Ok(Json(json!({ "status": "idle" }))),
        CancelOutcome::NotFound => Err(ApiError::not_found("no such session")),
    }
}

/// `POST /sessions/{id}/interactions/{interaction_id}`: answer a waiting card. The body is
/// the answer itself, `{"approved": …}` or `{"answers": […]}`.
pub(crate) async fn answer(
    State(assistant): State<Assistant>,
    Caller { principal, .. }: Caller,
    Path((session_id, interaction_id)): Path<(String, String)>,
    Body(body): Body<Value>,
) -> Result<Json<Value>, ApiError> {
    let answer =
        InteractionAnswer::parse(&body).map_err(|error| ApiError::invalid(error.to_string()))?;
    let delivery = match assistant
        .answer(&principal, &session_id, &interaction_id, answer)
        .await?
    {
        AnswerOutcome::Delivered => "delivered",
        AnswerOutcome::Relayed => "relayed",
    };
    Ok(Json(json!({ "delivery": delivery })))
}

/// `GET /status`: whether the assistant answers, and with which models. Deployment-wide, yet
/// behind the principal like every chat route: a missing authentication middleware fails closed.
pub(crate) async fn status(
    State(assistant): State<Assistant>,
    _: Caller,
) -> Result<Json<StatusBody>, ApiError> {
    let status = assistant.status().await?;
    Ok(Json(StatusBody::new(status, assistant.limits())))
}
