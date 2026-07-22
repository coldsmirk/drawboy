//! Session CRUD and manual compaction (PROTOCOL.md §7.2).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use drawboy::{
    AssistantConfig, CompactionMode, MemoryEntry, MemoryKind, MemoryScope, Message,
    assemble_context, build_compacted_history, compaction_cut, derive_ui_messages,
    estimate_text_tokens, estimate_tokens, parse_history, prune_stale_tool_results,
    summarize_history, truncate_start,
};
use serde_json::json;
use uuid::Uuid;

use crate::config::{effective_config, store_error_response};
use crate::ports::{CompletedTurn, DeleteOutcome, MemoryRecord};
use crate::turn::{TURN_LEASE, session_not_found, spawn_commit_retry, with_lease_retry};
use crate::{Assistant, AssistantInner, PROTOCOL_VERSION};

/// The watermark-advance fallback (summarization failed) aims the live context at this
/// percentage of whichever bound is tighter — the window or the assembled-context byte budget —
/// leaving headroom below the fold trigger either way.
const TRUNCATE_TARGET_PERCENT: u64 = 60;

/// Byte-per-token factor turning a token target into the byte budget `truncate_start` speaks —
/// matches the drawboy core's own estimate divisor.
const ESTIMATE_BYTES_PER_TOKEN: u64 = 4;

/// `GET /sessions` — lean summaries, most recently active first.
pub(crate) async fn list(State(assistant): State<Assistant>) -> Response {
    match assistant.inner.sessions.list().await {
        Ok(sessions) => Json(json!({ "sessions": sessions })).into_response(),
        Err(error) => store_error_response(error),
    }
}

/// `GET /sessions/{id}` — the display view: `messages` is derived from the canonical history,
/// the same derivation the live stream's frames reduce to, so a restored conversation renders
/// identically to the one that streamed.
pub(crate) async fn detail(State(assistant): State<Assistant>, Path(id): Path<String>) -> Response {
    let inner = &assistant.inner;
    match inner.sessions.get(&id).await {
        Ok(Some(session)) => {
            let history = parse_history(&session.history);
            // The gauge denominator comes from the *current* config (the window follows a
            // provider switch); tokens are whatever the session's last turn recorded.
            let window = effective_config(inner)
                .await
                .ok()
                .flatten()
                .map(|config| config.effective_context_window());
            let mut response = Json(json!({
                "id": session.id,
                "title": session.title,
                "created_at": session.created_at,
                "updated_at": session.updated_at,
                // Whether a turn currently holds this session's lease. The client's
                // send-reconciliation reads this after a transport failure: an active turn
                // means the message was delivered and its commit is still pending — the client
                // must not conclude "never sent" from the message's absence in `messages`.
                "turn_active": session.turn_token.is_some()
                    && session.locked_until.is_some_and(|until| until > chrono::Utc::now()),
                // The send-identity echo: which client-minted message id opened the running
                // turn (NULL for a message-less lease such as manual compaction), and which one
                // last committed into the transcript. Together with `turn_active` these
                // attribute the session's state to one specific send — the reconciliation probe
                // compares its own minted id, never message text.
                "turn_message_id": session.turn_message_id,
                "last_message_id": session.last_message_id,
                "messages": derive_ui_messages(&history, &inner.lexicon),
                "context": {
                    "tokens": session.context_tokens,
                    "window": window,
                },
            }))
            .into_response();
            response.headers_mut().insert(
                HeaderName::from_static("x-drawboy-protocol"),
                HeaderValue::from_static(PROTOCOL_VERSION),
            );
            response
        }
        Ok(None) => session_not_found(&id),
        Err(error) => store_error_response(error),
    }
}

/// `DELETE /sessions/{id}`. 204 on success, 404 when unknown, 409 while a turn lease is live —
/// a delete cannot stop the turn's executing tools, so it must wait for (or cancel) the turn
/// instead of erasing the transcript its side effects commit into.
pub(crate) async fn delete(State(assistant): State<Assistant>, Path(id): Path<String>) -> Response {
    match assistant.inner.sessions.delete(&id).await {
        Ok(DeleteOutcome::Deleted) => StatusCode::NO_CONTENT.into_response(),
        Ok(DeleteOutcome::Locked) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "a turn is running for this session; wait for it to finish (or cancel it) before deleting" })),
        )
            .into_response(),
        Ok(DeleteOutcome::NotFound) => session_not_found(&id),
        Err(error) => store_error_response(error),
    }
}

/// Store rows → the renderer's typed entries. A row whose scope/kind this build does not know
/// (impossible today; defensive against future vocabulary) is skipped rather than mis-rendered.
pub(crate) fn memory_entries(rows: Vec<MemoryRecord>) -> Vec<MemoryEntry> {
    rows.into_iter()
        .filter_map(|row| {
            Some(MemoryEntry {
                id: row.id,
                scope: MemoryScope::parse(&row.scope)?,
                scope_key: row.scope_key,
                kind: MemoryKind::parse(&row.kind)?,
                content: row.content,
            })
        })
        .collect()
}

/// Fold the transcript's live tail into the compaction memo: everything before the newest
/// exchange (the whole tail when it is a single oversized exchange) is summarized together with
/// the previous memo, and the watermark advances past it. The transcript is never touched — the
/// display keeps every turn; only what the model reads shrinks. When the summarizer fails, the
/// watermark advances without a memo update (hard fallback, aimed at 60% of the tighter of the
/// window and the byte budget) so the request still shrinks — the skipped slice simply goes
/// unmemoized. Returns the mode used and whether the watermark moved.
pub(crate) async fn fold_context(
    inner: &AssistantInner,
    config: &AssistantConfig,
    transcript: &[Message],
    summary: &mut Option<String>,
    summary_upto: &mut usize,
) -> (CompactionMode, bool) {
    let tail = &transcript[*summary_upto..];
    let cut = compaction_cut(tail);
    let fold_len = if cut == 0 { tail.len() } else { cut };
    if fold_len == 0 {
        return (CompactionMode::Summary, false);
    }
    // The summarizer reads the previous memo as its preamble plus the slice being folded, so the
    // new memo supersedes the old one without losing what it covered.
    let to_fold = &tail[..fold_len];
    let input = match summary.as_deref() {
        Some(previous) => build_compacted_history(previous, to_fold.to_vec(), &inner.lexicon),
        None => to_fold.to_vec(),
    };
    match summarize_history(config, &inner.directives, &input, &inner.lexicon).await {
        Ok(memo) => {
            *summary = Some(memo);
            *summary_upto += fold_len;
            (CompactionMode::Summary, true)
        }
        Err(error) => {
            tracing::warn!(%error, "assistant context summarization failed; advancing the watermark without a memo");
            let window_bytes =
                u64::from(config.effective_context_window()) * TRUNCATE_TARGET_PERCENT / 100
                    * ESTIMATE_BYTES_PER_TOKEN;
            let budget_bytes =
                (drawboy::HISTORY_BYTE_BUDGET as u64) * TRUNCATE_TARGET_PERCENT / 100;
            let target_bytes =
                usize::try_from(window_bytes.min(budget_bytes)).unwrap_or(usize::MAX);
            // Measure the cut against the SAME pruned view the model is actually sent (stale
            // oversized tool results elided), not the raw tail — the raw tail is larger, so a
            // cut computed on it would over-advance the watermark and drop recent history the
            // model would still have seen. Pruning preserves message count, so the cut index
            // maps back onto `tail` unchanged.
            let mut measured = tail.to_vec();
            prune_stale_tool_results(&mut measured);
            let cut = truncate_start(&measured, target_bytes);
            *summary_upto += cut;
            (CompactionMode::Truncate, cut > 0)
        }
    }
}

/// `POST /sessions/{id}/compact` — manual compaction. Claims the turn lease (409 while a turn
/// is running — a fold must never interleave with a turn), folds the live tail into the memo,
/// persists the watermark under the fence, and returns the display view (the full transcript —
/// a fold never removes visible turns) plus the estimated gauge. `{"compacted": false}` when
/// there was nothing to fold.
pub(crate) async fn compact(
    State(assistant): State<Assistant>,
    Path(id): Path<String>,
) -> Response {
    // The claim→fold→release sequence runs DETACHED from the HTTP connection: axum drops an
    // abandoned handler's future, and dropping it between the claim and the release would
    // strand the lease for its full term with no heartbeat and no releaser. The spawned task
    // always runs to its fenced release; an abandoned caller merely misses the response (the
    // work still lands — the same at-least-once shape as the background commit retry).
    match tokio::spawn(compact_inner(assistant, id.clone())).await {
        Ok(response) => response,
        Err(join_error) => {
            tracing::error!(%id, %join_error, "manual compaction task failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "compaction failed unexpectedly" })),
            )
                .into_response()
        }
    }
}

async fn compact_inner(assistant: Assistant, id: String) -> Response {
    let inner = &assistant.inner;
    let config = match effective_config(inner).await {
        Ok(Some(config)) => config,
        Ok(None) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "the assistant is not configured (save a provider first)" })),
            )
                .into_response();
        }
        Err(error) => return store_error_response(error),
    };

    // The claim's returned row doubles as the session read — no follow-up read whose transient
    // failure would strand the freshly-claimed lease (see the chat handler). A compaction lease
    // carries no user message (`None`): reconciliation must never attribute this lease to some
    // earlier send's id.
    let token = Uuid::new_v4();
    let session =
        match with_lease_retry(|| inner.sessions.claim(&id, token, TURN_LEASE, None)).await {
            Ok(Some(session)) => session,
            Ok(None) => {
                return match inner.sessions.get(&id).await {
                    Ok(Some(_)) => (
                        StatusCode::CONFLICT,
                        Json(json!({ "error": "a turn is already running for this session" })),
                    )
                        .into_response(),
                    Ok(None) => session_not_found(&id),
                    Err(error) => store_error_response(error),
                };
            }
            Err(error) => return store_error_response(error),
        };

    let transcript = parse_history(&session.history);
    let mut summary = session.summary.clone();
    let mut summary_upto = usize::try_from(session.summary_upto)
        .unwrap_or(0)
        .min(transcript.len());
    let (mode, changed) =
        fold_context(inner, &config, &transcript, &mut summary, &mut summary_upto).await;

    let unchanged_turn = || CompletedTurn {
        token,
        history: session.history.clone(),
        context_tokens: session.context_tokens,
        summary: session.summary.clone(),
        summary_upto: session.summary_upto,
        active_tool_groups: session.active_tool_groups.clone(),
    };

    if !changed {
        // Nothing folded: release the lease with everything unchanged. Retried like every lease
        // write, and handed to the background finalizer when the short retries fail — an
        // unreleased lease would 409 every send until expiry while the client's gate is already
        // open.
        if let Err(error) =
            with_lease_retry(|| inner.sessions.complete(&id, unchanged_turn())).await
        {
            spawn_commit_retry(inner.sessions.clone(), id, unchanged_turn());
            return store_error_response(error);
        }
        return Json(json!({ "compacted": false })).into_response();
    }

    // The fold only moves the watermark — the transcript is untouched, so the stored history is
    // committed verbatim and the display view stays the full conversation.
    let assembled = assemble_context(
        summary.as_deref(),
        &transcript[summary_upto..],
        &inner.lexicon,
    );
    let estimate = estimate_tokens(&assembled) + estimate_text_tokens(inner.host.system_prompt());
    let folded_turn = CompletedTurn {
        token,
        history: session.history.clone(),
        context_tokens: i64::try_from(estimate).ok(),
        summary: summary.clone(),
        summary_upto: i64::try_from(summary_upto).unwrap_or(i64::MAX),
        active_tool_groups: session.active_tool_groups.clone(),
    };
    match with_lease_retry(|| inner.sessions.complete(&id, folded_turn.clone())).await {
        Ok(_) => Json(json!({
            "compacted": true,
            "mode": mode,
            "messages": derive_ui_messages(&transcript, &inner.lexicon),
            "context": {
                "tokens": estimate,
                "window": config.effective_context_window(),
                "source": drawboy::UsageSource::Estimated,
            },
        }))
        .into_response(),
        Err(error) => {
            // The fold's result is not discarded on a longer outage: the background finalizer
            // keeps replaying the fenced release (the caller sees the failure either way).
            spawn_commit_retry(inner.sessions.clone(), id, folded_turn);
            store_error_response(error)
        }
    }
}
