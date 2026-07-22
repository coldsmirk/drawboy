//! The interaction answer endpoint (PROTOCOL.md §5.3).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::Assistant;
use crate::config::store_error_response;

/// Resolve a parked interaction (approval / question card): `POST /interactions/{id}`, body =
/// the response verbatim (`{"approved": bool}` for approvals, `{"answers": [...]}` for
/// questions). Resolved against the local broker when the interaction is parked on this
/// replica, otherwise broadcast through the host's relay to the replica that holds it. The
/// paired `tool_output_*` frame on the SSE stream is the real acknowledgement; this endpoint
/// only reports delivery.
pub(crate) async fn answer(
    State(assistant): State<Assistant>,
    Path(id): Path<String>,
    Json(response): Json<Value>,
) -> Response {
    let inner = &assistant.inner;
    // The id contract's boundary check (an oversized id would also blow the relay's NOTIFY
    // payload ceiling well before the store sees it).
    if crate::invalid_client_id(&id) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": format!(
                "an interaction id must be a non-empty string of at most {} characters without control characters",
                crate::MAX_ID_CHARS
            ) })),
        )
            .into_response();
    }
    if !response.is_object() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "the interaction response must be a JSON object" })),
        )
            .into_response();
    }
    if response.to_string().len() > inner.limits.max_interaction_response_bytes {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": format!(
                    "the interaction response exceeds {} bytes",
                    inner.limits.max_interaction_response_bytes
                ),
            })),
        )
            .into_response();
    }

    if inner.broker.resolve(&id, response.clone()) {
        return Json(json!({ "delivered": true })).into_response();
    }
    // Not parked here: relay to the replica that holds it. Delivery is best-effort by design —
    // an unknown id (stale card, already-resolved interaction) relays into silence, which is
    // exactly the idempotent behavior a double-click needs.
    match inner.relay.broadcast(&id, &response).await {
        Ok(()) => (StatusCode::ACCEPTED, Json(json!({ "delivered": false }))).into_response(),
        Err(error) => store_error_response(error),
    }
}
