//! Memory policy + entry management (PROTOCOL.md §7.5), sharing one validation/cap core with
//! the built-in `remember` tool (`memory_tools`).

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use drawboy::{MEMORY_BLOCK_TERMINATOR, MemoryKind, MemoryScope, MemorySettings};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::config::store_error_response;
use crate::ports::{InsertOutcome, MemoryRecord, NewMemory, StoreError};
use crate::turn::memory_policy;
use crate::{Assistant, AssistantInner};

/// One memory entry's management wire shape (timestamps and provenance included — the list is
/// the audit view).
fn memory_json(record: &MemoryRecord) -> Value {
    json!({
        "id": record.id,
        "scope": record.scope,
        "scope_key": record.scope_key,
        "kind": record.kind,
        "content": record.content,
        "source_session": record.source_session,
        "disabled": record.disabled,
        "created_at": record.created_at,
        "updated_at": record.updated_at,
    })
}

/// Reject content that could break out of the injected `<operator_memory>` block's data framing
/// (a stored entry carrying the block terminator could pass its tail off as instructions). The
/// renderer defangs it too ([`drawboy::memory_document`]); rejecting on write keeps the stored
/// data itself clean. Shared by every write path — the API create/update handlers and any
/// host-built `remember` tool going through [`apply_memory_create`].
pub fn check_memory_content(content: &str) -> Result<(), String> {
    if content
        .to_ascii_lowercase()
        .contains(MEMORY_BLOCK_TERMINATOR)
    {
        return Err(format!(
            "content must not contain the literal '{MEMORY_BLOCK_TERMINATOR}' marker"
        ));
    }
    Ok(())
}

/// How a memory write can fail, shared by the API handlers (422/409/500) and host-built
/// `remember` tools (error values) — one verdict vocabulary so the write paths cannot drift.
pub enum MemoryWriteError {
    /// The request itself is wrong; the message is display-ready.
    Invalid(String),
    /// The bucket is full (enabled entries ≥ cap); nothing was written.
    CapExceeded {
        count: u64,
        cap: u64,
    },
    Store(StoreError),
}

/// The shared create core behind `POST /memories` and host-built `remember` tools: one
/// validation + cap-enforcement path. `settings` is the policy the caller already read (both
/// callers need it beforehand anyway — a tool for its enabled gate, the handler for the caps).
pub async fn apply_memory_create(
    assistant: &Assistant,
    settings: &MemorySettings,
    scope: MemoryScope,
    scope_key: Option<String>,
    kind: MemoryKind,
    content: &str,
    source_session: Option<String>,
) -> Result<MemoryRecord, MemoryWriteError> {
    let inner: &AssistantInner = &assistant.inner;
    let content = content.trim();
    if content.is_empty() {
        return Err(MemoryWriteError::Invalid(
            "content must not be empty".to_owned(),
        ));
    }
    let max_chars = settings.entry_max_chars as usize;
    if content.chars().count() > max_chars {
        return Err(MemoryWriteError::Invalid(format!(
            "content exceeds the {max_chars}-character entry limit; distill it — memory wants conclusions, not transcripts"
        )));
    }
    if let Err(message) = check_memory_content(content) {
        return Err(MemoryWriteError::Invalid(message));
    }
    let scope_key = scope_key
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty());
    match (scope, &scope_key) {
        (MemoryScope::Scoped, None) => {
            return Err(MemoryWriteError::Invalid(
                "a scoped entry needs the owning scope key in 'scope_key'".to_owned(),
            ));
        }
        (MemoryScope::Platform, Some(key)) => {
            return Err(MemoryWriteError::Invalid(format!(
                "a platform-scoped entry carries no scope key; use scope \"scoped\" if this belongs to '{key}'"
            )));
        }
        _ => {}
    }
    // A scoped entry must name a scope the host recognizes — the host deserves a readable
    // verdict at the boundary rather than a foreign-key surprise below.
    if let Some(key) = &scope_key
        && let Err(message) = inner.host.validate_scope_key(key).await
    {
        return Err(MemoryWriteError::Invalid(message));
    }
    let cap = match scope {
        MemoryScope::Platform => settings.platform_cap,
        MemoryScope::Scoped => settings.scoped_cap,
    };
    match inner
        .memories
        .insert(
            NewMemory {
                id: Uuid::new_v4().to_string(),
                scope: scope.as_str().to_owned(),
                scope_key,
                kind: kind.as_str().to_owned(),
                content: content.to_owned(),
                source_session,
            },
            u64::from(cap),
        )
        .await
    {
        Ok(InsertOutcome::Inserted(saved)) => Ok(saved),
        Ok(InsertOutcome::CapExceeded { count, cap }) => {
            Err(MemoryWriteError::CapExceeded { count, cap })
        }
        Err(error) => Err(MemoryWriteError::Store(error)),
    }
}

/// `GET /memory/config` — the memory policy (defaults when never saved).
pub(crate) async fn get_policy(State(assistant): State<Assistant>) -> Response {
    match memory_policy(&assistant.inner).await {
        Ok(settings) => Json(settings).into_response(),
        Err(error) => store_error_response(error),
    }
}

/// `PUT /memory/config` — full-object save, validated rather than clamped: an explicit save
/// deserves an explicit verdict. Effective on every replica's next turn (read per use).
pub(crate) async fn put_policy(
    State(assistant): State<Assistant>,
    Json(settings): Json<MemorySettings>,
) -> Response {
    if let Err(message) = settings.validate() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": message })),
        )
            .into_response();
    }
    match assistant.inner.memories.put_policy(&settings).await {
        Ok(()) => Json(settings).into_response(),
        Err(error) => store_error_response(error),
    }
}

/// Query filters for the memory list.
#[derive(serde::Deserialize)]
pub(crate) struct MemoryListParams {
    scope: Option<String>,
    scope_key: Option<String>,
}

/// `GET /memories` — every entry, disabled included (this is the management and audit view),
/// optionally filtered by scope and/or scope key, newest first.
pub(crate) async fn list(
    State(assistant): State<Assistant>,
    Query(params): Query<MemoryListParams>,
) -> Response {
    if let Some(scope) = params.scope.as_deref()
        && MemoryScope::parse(scope).is_none()
    {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "scope must be \"platform\" or \"scoped\"" })),
        )
            .into_response();
    }
    match assistant
        .inner
        .memories
        .list(params.scope.as_deref(), params.scope_key.as_deref())
        .await
    {
        Ok(rows) => Json(json!({
            "memories": rows.iter().map(memory_json).collect::<Vec<_>>(),
        }))
        .into_response(),
        Err(error) => store_error_response(error),
    }
}

/// A memory create/update request body (create ignores `disabled` — a new entry is enabled by
/// construction; update reads it as the management toggle).
#[derive(serde::Deserialize)]
pub(crate) struct MemoryBody {
    scope: Option<String>,
    #[serde(default)]
    scope_key: Option<String>,
    kind: String,
    content: String,
    #[serde(default)]
    disabled: bool,
}

/// `POST /memories` — an operator-created entry (no session provenance), through the same
/// validation + cap core as a host's `remember` tool.
pub(crate) async fn create(
    State(assistant): State<Assistant>,
    Json(body): Json<MemoryBody>,
) -> Response {
    let settings = match memory_policy(&assistant.inner).await {
        Ok(settings) => settings,
        Err(error) => return store_error_response(error),
    };
    let Some(scope) = body.scope.as_deref().and_then(MemoryScope::parse) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "scope must be \"platform\" or \"scoped\"" })),
        )
            .into_response();
    };
    let Some(kind) = MemoryKind::parse(&body.kind) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "kind must be \"fact\", \"preference\", or \"lesson\"" })),
        )
            .into_response();
    };
    match apply_memory_create(
        &assistant,
        &settings,
        scope,
        body.scope_key,
        kind,
        &body.content,
        None,
    )
    .await
    {
        Ok(saved) => (StatusCode::CREATED, Json(memory_json(&saved))).into_response(),
        Err(MemoryWriteError::Invalid(message)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": message })),
        )
            .into_response(),
        Err(MemoryWriteError::CapExceeded { count, cap }) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("this scope already holds {count}/{cap} enabled entries; retire some or raise the cap in settings"),
            })),
        )
            .into_response(),
        Err(MemoryWriteError::Store(error)) => store_error_response(error),
    }
}

/// `PUT /memories/{id}` — the management edit: kind/content, plus the disabled toggle.
/// Re-enabling may carry a bucket past its cap; that is the operator's explicit choice (the cap
/// gates growth, not restoration). Scope and scope key are identity and never move.
pub(crate) async fn update(
    State(assistant): State<Assistant>,
    Path(id): Path<String>,
    Json(body): Json<MemoryBody>,
) -> Response {
    let settings = match memory_policy(&assistant.inner).await {
        Ok(settings) => settings,
        Err(error) => return store_error_response(error),
    };
    let Some(kind) = MemoryKind::parse(&body.kind) else {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "kind must be \"fact\", \"preference\", or \"lesson\"" })),
        )
            .into_response();
    };
    let content = body.content.trim();
    if content.is_empty() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "content must not be empty" })),
        )
            .into_response();
    }
    if content.chars().count() > settings.entry_max_chars as usize {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": format!("content exceeds the {}-character entry limit", settings.entry_max_chars),
            })),
        )
            .into_response();
    }
    if let Err(message) = check_memory_content(content) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": message })),
        )
            .into_response();
    }
    match assistant
        .inner
        .memories
        .update(&id, kind.as_str(), content, body.disabled)
        .await
    {
        Ok(Some(saved)) => Json(memory_json(&saved)).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such memory entry" })),
        )
            .into_response(),
        Err(error) => store_error_response(error),
    }
}

/// `DELETE /memories/{id}` — the hard delete (a host's `forget_memory` tool should only
/// soft-disable; removal for good is the operator's call).
pub(crate) async fn delete(State(assistant): State<Assistant>, Path(id): Path<String>) -> Response {
    match assistant.inner.memories.delete(&id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no such memory entry" })),
        )
            .into_response(),
        Err(error) => store_error_response(error),
    }
}
