//! The chat handler: one assistant turn as an SSE stream of protocol frames, with the whole
//! durability envelope around the drawboy core.
//!
//! Turn lifecycle: claim the session's turn lease (one turn per session, replica-safe) → spawn
//! the agent loop with an mpsc channel → answer with SSE draining that channel. The client
//! dropping the SSE connection drops the receiver, which cancels the loop at the last
//! consistent round boundary (`drawboy::run_turn`'s invariant); every exit path funnels through
//! the same persist-and-release write, so the lease can never leak and completed rounds always
//! survive.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use drawboy::{
    ActivatedGroups, AssistantConfig, AssistantError, ExecutionCursor, Frame, ImageMediaType,
    InteractionContext, InteractionPauses, MemorySettings, Message, MimeType, OneOrMany,
    UserContent, assemble_context, context_over_budget, derive_title, estimate_text_tokens,
    estimate_tokens, history_value, memory_document, parse_history, run_turn,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::config::{effective_config, store_error_response};
use crate::memory_tools::MemoryToolWiring;
use crate::ports::{CompletedTurn, StoreError};
use crate::sessions::{fold_context, memory_entries};
use crate::{Assistant, AssistantInner, PROTOCOL_HEADER, PROTOCOL_VERSION, TurnHandle};

/// The turn lease. No finite lease can bound the worst *legitimate* turn (up to
/// [`drawboy::MAX_TOOL_TURNS`] provider rounds, a parked approval card, a slow tool), so a
/// running turn *renews* the lease on a heartbeat — a renewal every [`TURN_LEASE`]/3 for the
/// turn task's whole lifetime, fenced on the turn's stable owner token (the claim's return).
/// The token never changes, so a renewal is idempotent and safely retried — even one whose
/// write landed but whose response was lost. A live turn is therefore never claimable: the
/// fenced commit and the approval probe only lose to a successor whose claim required this
/// replica's heartbeat to have already died with it (or the store to have been unreachable
/// across renewals). Expiry exists solely to free the sessions of a dead replica without a
/// reaper.
pub(crate) const TURN_LEASE: Duration = Duration::from_secs(15 * 60);

/// Interval of the background persistence retry that takes over when a turn's final commit
/// outlives [`with_lease_retry`]'s short window (a longer store outage). It replays the fenced
/// commit until it lands, is superseded, or the [`TURN_LEASE`] horizon passes — past that a
/// successor may legitimately own the session, and the per-round checkpoints already carried
/// every executed round.
const COMMIT_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// Buffered frames between the agent loop and the SSE writer; deltas are small and frequent.
const EVENT_BUFFER: usize = 64;

/// Pre-send precheck: if the *projected* occupancy (last known + the new message) crosses this
/// percentage of the window, compact before sending — the request must fit.
const PRECHECK_PERCENT: u64 = 95;

/// End-of-turn auto-compaction threshold, as a percentage of the window.
const AUTO_COMPACT_PERCENT: u64 = 85;

/// Bounded retry for the session lease writes. Safe because each is idempotent under a stable
/// identity — the turn's owner token (commit/claim replay under the same token matches the row
/// it already owns, or reports its terminal outcome) or a caller-minted session id — so a write
/// whose response was lost can simply be sent again. Turns a transient store hiccup into a
/// landed write instead of a lost transcript or a phantom 15-minute occupation.
pub(crate) async fn with_lease_retry<T, F, Fut>(mut write: F) -> Result<T, StoreError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, StoreError>>,
{
    let mut attempt: u32 = 0;
    loop {
        match write().await {
            Ok(value) => return Ok(value),
            Err(error) if attempt < 2 => {
                attempt += 1;
                tracing::warn!(%error, attempt, "assistant lease write failed; retrying");
                tokio::time::sleep(Duration::from_millis(300 * u64::from(attempt))).await;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Keep replaying a fenced `complete` in the background after [`with_lease_retry`]'s short
/// window failed — a store outage of a few seconds must not strand the lease for its full term
/// (the caller has already reported the failure; what remains is landing the release).
/// Idempotent under the stable token: a replay of a write that landed reports `false`. Stops
/// when the write lands, is superseded, or the [`TURN_LEASE`] horizon passes — past that a
/// successor may legitimately own the session.
pub(crate) fn spawn_commit_retry(
    sessions: Arc<dyn crate::SessionStore>,
    session_id: String,
    turn: CompletedTurn,
) {
    tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + TURN_LEASE;
        loop {
            tokio::time::sleep(COMMIT_RETRY_INTERVAL).await;
            if tokio::time::Instant::now() > deadline {
                tracing::error!(%session_id, "assistant turn commit still failing at the lease horizon; giving up (a successor may own the session now)");
                return;
            }
            match sessions.complete(&session_id, turn.clone()).await {
                Ok(true) => {
                    tracing::info!(%session_id, "assistant turn commit landed on a background retry");
                    return;
                }
                Ok(false) => {
                    tracing::warn!(%session_id, "assistant turn commit was fenced out during background retries (superseded)");
                    return;
                }
                Err(_) => {}
            }
        }
    });
}

/// Aborts the wrapped task when dropped. The lease heartbeat must die with its turn task —
/// including a panicking one: a plainly-held JoinHandle merely detaches on unwind, and a
/// detached heartbeat would renew the turnless lease forever, answering every later chat
/// attempt with 409 until the process restarts.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The `POST /chat` body (PROTOCOL.md §7.1).
#[derive(serde::Deserialize)]
pub(crate) struct ChatRequest {
    /// Continue this session; omitted = start a new one.
    session_id: Option<String>,
    /// The user's message. May be empty when `attachments` carry the content.
    #[serde(default)]
    message: String,
    /// Inline image attachments (base64, no data-URL prefix). Rejected unless the configured
    /// model is vision-capable.
    #[serde(default)]
    attachments: Vec<ChatAttachment>,
    /// The host-defined context payload (opaque here — the [`crate::Host`] interprets it).
    #[serde(default)]
    context: Option<Value>,
    /// Client-minted identity for THIS user message, persisted on the session (the running
    /// turn's `turn_message_id`, folded into `last_message_id` when the message commits) and
    /// echoed by `GET /sessions/{id}` — what lets a client whose transport died before any
    /// frame reconcile "did my send land?" exactly, instead of guessing from message text.
    /// Minted server-side when omitted, so the invariant (every chat turn carries one) holds
    /// for bare API callers too. An opaque string (PROTOCOL.md §2 id conventions), bounded at
    /// the boundary because it is persisted and echoed.
    #[serde(default)]
    client_message_id: Option<String>,
}

/// One inline image attachment.
#[derive(serde::Deserialize)]
pub(crate) struct ChatAttachment {
    /// The image MIME type (`image/png`, `image/jpeg`, `image/webp`, `image/gif`).
    media_type: String,
    /// Base64-encoded image bytes (bare, without a `data:` prefix).
    data: String,
}

/// Build the (possibly multimodal) rig user message: images first, then the text — or an error
/// response when an attachment is unacceptable.
fn build_user_message(
    message: &str,
    attachments: &[ChatAttachment],
    config: &AssistantConfig,
    limits: &crate::Limits,
) -> Result<Message, Box<Response>> {
    let unprocessable = |error: String| {
        Box::new(
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({ "error": error })),
            )
                .into_response(),
        )
    };
    if !attachments.is_empty() && !config.supports_vision() {
        return Err(unprocessable(
            "the configured model does not accept image input (per its model data, or the assistant settings for unrecognized models)".to_owned(),
        ));
    }
    if attachments.len() > limits.max_attachments {
        return Err(unprocessable(format!(
            "at most {} image attachments per message",
            limits.max_attachments
        )));
    }

    let mut parts: Vec<UserContent> = Vec::new();
    for attachment in attachments {
        let Some(media_type) = ImageMediaType::from_mime_type(attachment.media_type.trim()) else {
            return Err(unprocessable(format!(
                "unsupported image type '{}'",
                attachment.media_type
            )));
        };
        if attachment.data.len() > limits.max_attachment_base64_bytes {
            return Err(unprocessable(format!(
                "an image attachment exceeds {} base64 bytes",
                limits.max_attachment_base64_bytes
            )));
        }
        if attachment.data.trim().is_empty() {
            return Err(unprocessable("an image attachment is empty".to_owned()));
        }
        parts.push(UserContent::image_base64(
            attachment.data.clone(),
            Some(media_type),
            None,
        ));
    }
    // An image-only message is legitimate; text is appended when present (or as the sole part).
    if !message.trim().is_empty() || parts.is_empty() {
        parts.push(UserContent::text(message));
    }
    let content = OneOrMany::many(parts)
        .map_err(|_| unprocessable("message must not be empty".to_owned()))?;
    Ok(Message::User { content })
}

/// The memory policy in force: the stored setting with out-of-range values repaired — a
/// hand-edited row must never break a turn.
pub(crate) async fn memory_policy(inner: &AssistantInner) -> Result<MemorySettings, StoreError> {
    Ok(inner
        .memories
        .policy()
        .await?
        .map(MemorySettings::clamped)
        .unwrap_or_default())
}

/// Run one assistant turn: `POST /chat`, answered as an SSE stream of protocol frames
/// (data-only). The first frame names the session and the send identity; `finish` is terminal.
pub(crate) async fn chat(
    State(assistant): State<Assistant>,
    Json(request): Json<ChatRequest>,
) -> Response {
    let inner = assistant.inner.clone();
    let config = match effective_config(&inner).await {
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

    let message = request.message.trim().to_owned();
    if message.is_empty() && request.attachments.is_empty() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "message must not be empty" })),
        )
            .into_response();
    }
    if message.chars().count() > inner.limits.max_message_chars {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": format!("message exceeds {} characters", inner.limits.max_message_chars) })),
        )
            .into_response();
    }
    let user_message =
        match build_user_message(&message, &request.attachments, &config, &inner.limits) {
            Ok(user_message) => user_message,
            Err(response) => return *response,
        };
    // This send's identity, stamped on the claim below and echoed by GET session; minted here
    // when the caller sent none. Client-supplied ids are opaque, but they are persisted and
    // echoed — bound them at the boundary.
    if let Some(id) = request.client_message_id.as_deref()
        && crate::invalid_client_id(id)
    {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": format!(
                "client_message_id must be a non-empty string of at most {} characters without control characters",
                crate::MAX_ID_CHARS
            ) })),
        )
            .into_response();
    }
    let message_id = request
        .client_message_id
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    // Resolve the session and claim its turn lease — the replica-safe "one turn per session"
    // gate. The claim's returned row is also the history read: one atomic statement, so the
    // history can never be stale relative to the lease, and there is no follow-up read to fail
    // after the claim landed (which would 500 with the lease held and nothing to release it). A
    // fresh session is born claimed, closing the create/claim race. The lease identity (token,
    // and the fresh session's id) is minted HERE so both writes are replayable —
    // `with_lease_retry` can resend a claim or create whose response was lost and land on the
    // row it already owns.
    let (
        session_id,
        token,
        mut transcript,
        stored_tokens,
        mut summary,
        mut summary_upto,
        sticky_groups,
    ) = match request.session_id {
        Some(id) => {
            let minted = Uuid::new_v4();
            let session = match with_lease_retry(|| {
                inner
                    .sessions
                    .claim(&id, minted, TURN_LEASE, Some(&message_id))
            })
            .await
            {
                Ok(Some(session)) => session,
                // The claim refuses for an unknown session and for a held lease alike —
                // disambiguate with a read (it has no lease to respect: 404 vs 409 only).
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
            let stored_tokens = session
                .context_tokens
                .and_then(|tokens| u64::try_from(tokens).ok());
            let transcript = parse_history(&session.history);
            // Clamp against a corrupt watermark: past-the-end would panic the slice below.
            let upto = usize::try_from(session.summary_upto)
                .unwrap_or(0)
                .min(transcript.len());
            // The session's sticky tool groups: parsed tolerantly — a malformed value (only
            // the commit writes it) degrades to "core only", which merely costs the model a
            // re-load.
            let sticky: Vec<String> =
                serde_json::from_value(session.active_tool_groups).unwrap_or_default();
            (
                id,
                minted,
                transcript,
                stored_tokens,
                session.summary,
                upto,
                sticky,
            )
        }
        None => {
            let title = derive_title(&message, &inner.lexicon);
            let fresh_id = Uuid::new_v4().to_string();
            let minted = Uuid::new_v4();
            match with_lease_retry(|| {
                inner
                    .sessions
                    .create(&fresh_id, minted, &title, TURN_LEASE, &message_id)
            })
            .await
            {
                // Creation claims under the minted token by construction (the replay path
                // verifies it), so the token needs no read-back.
                Ok(session) => (session.id, minted, Vec::new(), None, None, 0, Vec::new()),
                Err(error) => return store_error_response(error),
            }
        }
    };

    // Durable memory: policy and enabled entries are read per turn, never cached, so a settings
    // save or an entry edit takes effect on every replica's next turn. A failed read fails
    // CLOSED — the feature is a persistent-state writer, and a store hiccup must not resurrect
    // it when the operator may have deliberately disabled it. It only costs this turn its
    // memory; it must never break the turn.
    let memory = match memory_policy(&inner).await {
        Ok(settings) => settings,
        Err(error) => {
            tracing::warn!(%error, "assistant memory settings read failed; disabling memory for this turn (fail-closed)");
            MemorySettings {
                enabled: false,
                ..MemorySettings::default()
            }
        }
    };
    let scope_key = inner.host.memory_scope_key(request.context.as_ref());
    let memory_block = if memory.enabled {
        match inner.memories.for_turn(scope_key.as_deref()).await {
            Ok(rows) => memory_document(&memory_entries(rows), memory.inject_budget_bytes as usize),
            Err(error) => {
                tracing::warn!(%error, "assistant memory read failed; running the turn without it");
                None
            }
        }
    } else {
        None
    };

    // The host's environment context renders to a per-turn document (sent alongside the prompt,
    // not persisted — it reflects "now" and is rebuilt from the client on every turn). The
    // memory block rides the same channel, ahead of it: memory is the stabler half across
    // turns.
    let environment_document = inner.host.context_document(request.context.as_ref());
    let context_document = match (memory_block, environment_document) {
        (Some(memory), Some(environment)) => Some(format!("{memory}\n\n{environment}")),
        (memory, environment) => memory.or(environment),
    };

    // The turn runs in its own task; the handler returns the SSE response that drains it. The
    // client dropping the response drops the receiver → the loop's next send fails →
    // ClientGone.
    let (events, receiver) = mpsc::channel::<Frame>(EVENT_BUFFER);
    // The turn's lease probe: a fenced lease RENEWAL, not a read. The heartbeat keeps a live
    // turn leased, so an arriving approval normally finds the lease held — but if renewals were
    // missed (a store outage) the session became claimable, and a mutation must not run once a
    // successor owns it: a side effect whose transcript record the successor's fence discards
    // is an invisible mutation. Renewing under the turn's token both detects that supersession
    // and re-arms a full lease at the moment execution starts. A renewal that fails (superseded,
    // or the store is unreachable) reports not-current: refusing a legitimate approval costs
    // one re-ask; executing an invisible mutation costs the audit trail.
    let lease_probe: drawboy::LeaseProbe = {
        let sessions = inner.sessions.clone();
        let session_id = session_id.clone();
        Arc::new(move || {
            let sessions = sessions.clone();
            let session_id = session_id.clone();
            Box::pin(async move {
                matches!(
                    sessions.renew(&session_id, token, TURN_LEASE).await,
                    Ok(true)
                )
            })
        })
    };
    // The session's activation set: seeded with the sticky groups (they pre-register into the
    // core), extended mid-turn by load_tool_group, persisted by the commit — the union, so a
    // group never un-loads.
    let activated_groups = ActivatedGroups::seeded(sticky_groups);
    let turn_handle = TurnHandle {
        session_id: session_id.clone(),
        frames: events.clone(),
        interactions: InteractionContext {
            broker: inner.broker.clone(),
            frames: events.clone(),
            pauses: InteractionPauses::new(),
            cursor: ExecutionCursor::new(),
        },
        lease: lease_probe,
        activated_groups: activated_groups.clone(),
        // The same policy snapshot and scope key the injection above used — the built-in memory
        // tools must enforce exactly what this turn's <operator_memory> block reflected.
        memory: MemoryToolWiring {
            assistant: assistant.clone(),
            settings: memory,
            scope_key: scope_key.clone(),
            session_id: session_id.clone(),
        },
    };
    // The kit re-attaches the turn's interaction context so the pause clock and executing-call
    // cursor are always the turn's own, whatever the host's toolset builder did.
    let tools = inner
        .host
        .toolset(&turn_handle)
        .with_interaction_context(&turn_handle.interactions);
    let turn_inner = inner.clone();
    tokio::spawn(async move {
        let inner = turn_inner;
        // The lease heartbeat (see [`TURN_LEASE`]): a token-fenced renewal every third of the
        // lease, for as long as the turn runs. Supersession stops it for good; a failed tick
        // simply retries — the stable token makes the retry safe even when the failed tick's
        // write actually landed (the lease has two more ticks of slack before it could lapse).
        // Held as an [`AbortOnDrop`] guard so every turn exit — the commit below, but equally a
        // panic anywhere in this task — takes the heartbeat down with it.
        let heartbeat = AbortOnDrop(tokio::spawn({
            let sessions = inner.sessions.clone();
            let session_id = session_id.clone();
            async move {
                loop {
                    tokio::time::sleep(TURN_LEASE / 3).await;
                    match sessions.renew(&session_id, token, TURN_LEASE).await {
                        Ok(true) => {}
                        Ok(false) => {
                            tracing::warn!(%session_id, "assistant turn was superseded mid-run; stopping its lease heartbeat");
                            return;
                        }
                        Err(error) => {
                            tracing::warn!(%session_id, %error, "assistant lease heartbeat renewal failed; will retry");
                        }
                    }
                }
            }
        }));
        let _ = events
            .send(Frame::TurnStart {
                session_id: session_id.clone(),
                message_id,
            })
            .await;
        let window = u64::from(config.effective_context_window());

        // The model's request context: the compaction memo standing in for the folded past,
        // then the transcript's live tail. The transcript itself is append-only — display
        // truth.
        let mut assembled = assemble_context(
            summary.as_deref(),
            &transcript[summary_upto..],
            &inner.lexicon,
        );

        // Pre-send precheck: the request must fit — the token side (projected occupancy = the
        // better of the last reported number and the local estimate, plus the new message,
        // against 95% of the window) and the byte side (the assembled-context budget) alike.
        // Folding after an overflow error would be too late.
        let occupancy = stored_tokens
            .unwrap_or(0)
            .max(estimate_tokens(&assembled) + estimate_text_tokens(inner.host.system_prompt()));
        let projected = occupancy + estimate_tokens(std::slice::from_ref(&user_message));
        if (projected * 100 > window * PRECHECK_PERCENT || context_over_budget(&assembled))
            && !assembled.is_empty()
            && fold_with_events(
                &inner,
                &config,
                &transcript,
                &mut summary,
                &mut summary_upto,
                &events,
            )
            .await
            .is_some()
        {
            assembled = assemble_context(
                summary.as_deref(),
                &transcript[summary_upto..],
                &inner.lexicon,
            );
        }

        // Durable checkpoints (see `SessionStore::checkpoint`): before every mutating tool
        // executes (the intent — record-before-execute) and after every completed round, the
        // transcript-so-far lands under the turn's fence. The outcome is load-bearing: a write
        // that cannot land (after `with_lease_retry`) reports it, and the turn loop aborts
        // rather than running further side effects that no record could cover.
        let checkpoint: drawboy::TurnCheckpoint = {
            let sessions = inner.sessions.clone();
            let base = Arc::new(transcript.clone());
            let session_id = session_id.clone();
            Arc::new(move |turn_messages| {
                let sessions = sessions.clone();
                let base = base.clone();
                let session_id = session_id.clone();
                Box::pin(async move {
                    let mut full = (*base).clone();
                    full.extend(turn_messages);
                    let payload = history_value(&full);
                    match with_lease_retry(|| {
                        sessions.checkpoint(&session_id, payload.clone(), token)
                    })
                    .await
                    {
                        Ok(true) => drawboy::CheckpointOutcome::Persisted,
                        Ok(false) => {
                            tracing::warn!(%session_id, "assistant turn checkpoint found the turn superseded; aborting the turn");
                            drawboy::CheckpointOutcome::Superseded
                        }
                        Err(error) => {
                            tracing::error!(%session_id, %error, "assistant turn checkpoint failed after retries; aborting the turn");
                            drawboy::CheckpointOutcome::Unavailable
                        }
                    }
                })
            })
        };

        // The turn only appends to `assembled` (run_turn's contract) — everything past the
        // prefix is this turn's new messages, lifted verbatim onto the transcript afterwards.
        let context_prefix = assembled.len();
        let outcome = run_turn(
            &config,
            inner.host.system_prompt(),
            context_document.as_deref(),
            tools,
            &mut assembled,
            user_message,
            &events,
            checkpoint,
            &inner.lexicon,
        )
        .await;
        transcript.extend_from_slice(&assembled[context_prefix..]);

        // What the fenced commit records for the gauge: the turn's reported usage, refreshed by
        // an auto-compaction's estimate; a failed turn keeps the previous number.
        let mut context_tokens: Option<i64> =
            stored_tokens.and_then(|tokens| i64::try_from(tokens).ok());
        match outcome {
            Ok(usage) => {
                context_tokens = i64::try_from(usage.used).ok();
                // End-of-turn auto-fold: once the window is 85% occupied or the assembled
                // context is over its byte budget, fold the past into the memo so the *next*
                // turn starts compact. The transcript keeps every turn either way.
                if (usage.used * 100 > window * AUTO_COMPACT_PERCENT
                    || context_over_budget(&assembled))
                    && let Some(estimate) = fold_with_events(
                        &inner,
                        &config,
                        &transcript,
                        &mut summary,
                        &mut summary_upto,
                        &events,
                    )
                    .await
                {
                    context_tokens = i64::try_from(estimate).ok();
                }
            }
            Err(AssistantError::ClientGone) => {
                tracing::debug!(%session_id, "assistant client disconnected mid-turn");
            }
            Err(error) => {
                tracing::error!(%session_id, %error, "assistant turn failed");
                // Runtime terminations become machine-readable aborts; provider failures carry
                // their display-ready message.
                let frame = match error.abort_reason() {
                    Some(reason) => Frame::Abort { reason },
                    None => Frame::Error {
                        message: error.to_string(),
                    },
                };
                let _ = events.send(frame).await;
            }
        }

        // Every exit path — success, failure, disconnect — persists the appended transcript and
        // the context watermark, and releases the lease in one fenced write, retried on
        // transient store failures (safe: the write is idempotent under the stable token — a
        // replay of one that landed reports `false`, never double-applies). A `false` outcome
        // means the token no longer names this turn: another turn claimed the session after
        // missed heartbeats (its history is discarded — the successor owns the conversation),
        // or a retried commit already landed.
        //
        // The commit precedes the terminal `finish`: the client must never read a clean end
        // while persistence is still in doubt. When the short retries fail, the failure is
        // surfaced as an error frame and a background task keeps replaying the fenced write
        // (idempotent under the stable token) until it lands, is superseded, or the lease
        // horizon passes — the per-round checkpoints already cover every executed round, so
        // what is at stake here is the trailing text and the watermark.
        //
        // The heartbeat stops before the commit. There is no ordering hazard: a renewal racing
        // the abort either extends a lease this commit is about to clear, or finds the token
        // already cleared and stops — the token the commit fences on never changes either way.
        drop(heartbeat);
        let turn = CompletedTurn {
            token,
            history: history_value(&transcript),
            context_tokens,
            summary: summary.clone(),
            summary_upto: i64::try_from(summary_upto).unwrap_or(i64::MAX),
            // The sticky-group union: seeded groups plus whatever load_tool_group activated
            // this turn — persisted even on an aborted turn (activation is in-process state
            // with no side effect to audit; re-registering next turn is simply cheaper than
            // re-discovery).
            active_tool_groups: json!(activated_groups.snapshot()),
        };
        match with_lease_retry(|| inner.sessions.complete(&session_id, turn.clone())).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::warn!(%session_id, "assistant turn commit was fenced out (superseded, or a retried commit already landed)");
            }
            Err(error) => {
                tracing::error!(%session_id, %error, "failed to persist assistant turn; retrying in the background");
                let _ = events
                    .send(Frame::Error {
                        message: inner.lexicon.error_commit_pending.clone(),
                    })
                    .await;
                spawn_commit_retry(inner.sessions.clone(), session_id, turn);
            }
        }
        let _ = events.send(Frame::Finish).await;
    });

    let stream = futures::stream::unfold(receiver, |mut receiver| async move {
        let frame = receiver.recv().await?;
        let event = Event::default().json_data(&frame).unwrap_or_else(|_| {
            Event::default().data("{\"type\":\"error\",\"message\":\"serialization failure\"}")
        });
        Some((Ok::<Event, Infallible>(event), receiver))
    });
    let mut response = Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response();
    response.headers_mut().insert(
        HeaderName::from_static("x-drawboy-protocol"),
        HeaderValue::from_static(PROTOCOL_VERSION),
    );
    debug_assert_eq!(PROTOCOL_HEADER.to_ascii_lowercase(), "x-drawboy-protocol");
    response
}

pub(crate) fn session_not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": format!("unknown assistant session '{id}'") })),
    )
        .into_response()
}

/// The auto-fold wrapper for a live turn: brackets [`fold_context`] with
/// `compaction_start`/`compaction_end` frames (always exactly one terminal pair — a missing
/// terminal would wedge the client's compacting state) and closes with a fresh estimated gauge
/// snapshot over the re-assembled context. Returns the post-fold estimate when the watermark
/// moved.
async fn fold_with_events(
    inner: &AssistantInner,
    config: &AssistantConfig,
    transcript: &[Message],
    summary: &mut Option<String>,
    summary_upto: &mut usize,
    events: &mpsc::Sender<Frame>,
) -> Option<u64> {
    // A gone client skips the fold entirely: the summarizer is an LLM call that would only
    // delay the lease release the disconnected user's next request is waiting on, for a result
    // nobody sees — the next live turn folds instead. Skipping before the compaction_start
    // frame keeps the terminal-pair invariant: no frame, no pair to complete.
    if events.is_closed() {
        return None;
    }
    let _ = events.send(Frame::CompactionStart).await;
    let (mode, changed) = tokio::select! {
        biased;
        _ = events.closed() => {
            // Disconnected mid-fold: the summarizer is a pure LLM call (summary/watermark
            // mutate only after it returns), so cancelling it here is safe — and releases the
            // lease in seconds instead of holding it to the summary timeout for a result
            // nobody would see. No compaction_end frame: the channel is closed, no client
            // holds the pending pair.
            return None;
        }
        outcome = fold_context(inner, config, transcript, summary, summary_upto) => outcome,
    };
    let _ = events
        .send(Frame::CompactionEnd {
            mode,
            failed: !changed,
        })
        .await;
    if !changed {
        return None;
    }
    let assembled = assemble_context(
        summary.as_deref(),
        &transcript[*summary_upto..],
        &inner.lexicon,
    );
    let estimate = estimate_tokens(&assembled) + estimate_text_tokens(inner.host.system_prompt());
    let _ = events
        .send(Frame::Usage {
            used: estimate,
            max: config.effective_context_window(),
            source: drawboy::UsageSource::Estimated,
        })
        .await;
    Some(estimate)
}
