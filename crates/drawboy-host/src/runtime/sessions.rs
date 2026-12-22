//! Session reads, manual compaction, cancels, and interaction answers.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use drawboy::{
    CancelReason, CompactionMode, Entry, FoldRecord, InteractionAnswer, InvalidAnswer, ModelConfig,
    Occupancy, RequestPurpose, RequestUsage, Resolution, Transport, TurnCancel, UiMessage,
    decode_entries, derive_ui_messages,
};
use futures::FutureExt as _;
use serde_json::Value;
use tracing::Instrument as _;
use uuid::Uuid;

use crate::host::{HostContext, TurnContext};
use crate::id::check_id;
use crate::principal::Principal;
use crate::providers::{Unchosen, choice_id};
use crate::refusal::HostRefusal;
use crate::runtime::Inner;
use crate::runtime::turn::{
    Settled, beating, fold_row, history, prepared_by_host, record_usage, release, settle,
};
use crate::store::{
    CancelOutcome, ClaimOutcome, ClaimRequest, Lease, Published, RelayedAnswer, StoreError,
    TurnCommit, with_retry,
};

/// How full a session's context is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContextGauge {
    /// Occupancy after the latest turn, when known.
    pub occupancy: Option<Occupancy>,
    /// The window of the model the session continues on, when the assistant is configured.
    pub window: Option<u32>,
}

/// A session as the client renders it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SessionView {
    pub id: String,
    /// `None` where the first message gave none.
    pub title: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// The transcript's length — where the next turn starts.
    pub length: u32,
    /// The position the messages start at.
    pub since: u32,
    /// Whether a turn runs now: a send whose message is not in `messages` yet may still land.
    pub turn_active: bool,
    /// The message that opened the running turn.
    pub turn_message_id: Option<String>,
    /// The most recent user message durably recorded — a client compares its own send's id.
    pub last_message_id: Option<String>,
    /// The model the latest reply among `messages` ran on, as a choice id
    /// ([`crate::ModelChoice::id`]) — offered or not any longer; `None` when the read holds no
    /// reply.
    pub model: Option<String>,
    pub messages: Vec<UiMessage>,
    pub context: ContextGauge,
}

/// Why a session read failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SessionError {
    #[error("no such session")]
    NotFound,
    /// `since` must be a turn's first position (a `turn_start` position).
    #[error("since must be the first position of a turn")]
    NotATurnBoundary,
    #[error("the session's transcript cannot be read: {0}")]
    Unreadable(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

pub(crate) async fn read(
    inner: &Arc<Inner>,
    principal: &Principal,
    session_id: &str,
    since: u32,
) -> Result<SessionView, SessionError> {
    let read = inner
        .sessions
        .read(principal, session_id, since)
        .await?
        .ok_or(SessionError::NotFound)?;
    if since > read.meta.length {
        return Err(SessionError::NotATurnBoundary);
    }
    let entries = decode_entries(&read.entries, since as usize)
        .map_err(|error| SessionError::Unreadable(error.to_string()))?;
    if entries
        .first()
        .is_some_and(|entry| !matches!(entry, Entry::User(_)))
    {
        return Err(SessionError::NotATurnBoundary);
    }
    let folds = read
        .folds
        .iter()
        .map(|row| FoldRecord::decode(&row.record))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| SessionError::Unreadable(error.to_string()))?;
    let model = entries.iter().rev().find_map(|entry| match entry {
        Entry::Assistant(reply) => Some(choice_id(&reply.origin.provider, &reply.origin.model)),
        _ => None,
    });
    // The gauge measures against the model the session continues on: its latest reply's while
    // that one is offered, the default's otherwise.
    let window = match inner.models.catalog().await {
        Ok(catalog) => model
            .as_deref()
            .and_then(|id| catalog.find(id))
            .or_else(|| catalog.default_id().and_then(|id| catalog.find(id)))
            .map(|choice| choice.context_window),
        Err(error) => {
            tracing::warn!(%error, "reading the configuration for the gauge failed");
            None
        }
    };
    let meta = read.meta;
    Ok(SessionView {
        model,
        messages: derive_ui_messages(&entries, since, &folds),
        context: ContextGauge {
            occupancy: meta.occupancy,
            window,
        },
        id: meta.id,
        title: meta.title,
        created_at: meta.created_at,
        updated_at: meta.updated_at,
        length: meta.length,
        since,
        turn_active: meta.turn_active,
        turn_message_id: meta.turn_message_id,
        last_message_id: meta.last_message_id,
    })
}

/// Where the user message `message_id` was recorded in the session's transcript — `None` when
/// the transcript does not hold it. What a client whose send got no answer asks: the latest ids
/// of a session say nothing about an earlier message once a later one landed after it.
pub(crate) async fn message_position(
    inner: &Arc<Inner>,
    principal: &Principal,
    session_id: &str,
    message_id: &str,
) -> Result<Option<u32>, SessionError> {
    let read = inner
        .sessions
        .read(principal, session_id, 0)
        .await?
        .ok_or(SessionError::NotFound)?;
    let entries = decode_entries(&read.entries, 0)
        .map_err(|error| SessionError::Unreadable(error.to_string()))?;
    Ok((0u32..).zip(&entries).find_map(|(position, entry)| {
        matches!(entry, Entry::User(user) if user.message_id == message_id).then_some(position)
    }))
}

/// A conversation to fold now.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CompactRequest {
    pub session_id: String,
    /// The model the fold is sized for, and that writes the memo — the one the session's next turn
    /// runs on: a [`crate::ModelChoice`] id; `None`: the default.
    pub model: Option<String>,
    /// The client's opaque context value, as a chat request carries it
    /// ([`crate::ChatRequest::context`]). Untrusted.
    pub context: Option<Value>,
    /// What the host established about the request ([`HostContext`]).
    pub host_context: HostContext,
}

impl CompactRequest {
    /// Fold the session `session_id`, for the default model.
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            model: None,
            context: None,
            host_context: HostContext::default(),
        }
    }
}

/// A manual compaction's result.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Compaction {
    /// Whether anything was folded (a short session has nothing to fold).
    pub compacted: bool,
    pub mode: Option<CompactionMode>,
    /// The memo now standing in for the folded past.
    pub memo: Option<String>,
    pub context: ContextGauge,
}

/// Why a manual compaction failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CompactError {
    #[error("the assistant is not configured")]
    NotConfigured,
    /// The request names a model that is not offered (any longer).
    #[error("the model '{0}' is not offered")]
    ModelUnavailable(String),
    #[error("the assistant is shutting down")]
    ShuttingDown,
    #[error("no such session")]
    NotFound,
    #[error("a turn is running for this session")]
    Busy,
    /// The host refuses it, or failed to decide ([`crate::Host::prepare`]).
    #[error("{0}")]
    Host(HostRefusal),
    #[error("the session's transcript cannot be read: {0}")]
    Unreadable(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("the compaction failed unexpectedly")]
    Internal,
}

pub(crate) async fn compact(
    inner: &Arc<Inner>,
    principal: &Principal,
    request: CompactRequest,
) -> Result<Compaction, CompactError> {
    if inner.shutdown.is_cancelled() {
        return Err(CompactError::ShuttingDown);
    }
    let config = inner
        .models
        .catalog()
        .await?
        .choose(request.model.as_deref())
        .map_err(|unchosen| match unchosen {
            Unchosen::Off => CompactError::NotConfigured,
            Unchosen::NotOffered(id) => CompactError::ModelUnavailable(id),
        })?;
    let transport = Transport::connect(&config, &inner.http);
    let turn = TurnContext {
        principal: principal.clone(),
        host_context: request.host_context,
        session_id: request.session_id,
        client_context: request.context,
        message: None,
        memory_tools: None,
    };
    // Detached from the caller: the claim, the fold, and the commit always run to their end.
    let task = inner
        .tasks
        .spawn(fold_session(inner.clone(), turn, config, transport).in_current_span());
    task.await.unwrap_or(Err(CompactError::Internal))
}

async fn fold_session(
    inner: Arc<Inner>,
    turn: TurnContext,
    config: ModelConfig,
    transport: Transport,
) -> Result<Compaction, CompactError> {
    let (principal, session_id) = (turn.principal.clone(), turn.session_id.clone());
    let token = Uuid::new_v4();
    let claim = ClaimRequest {
        session_id: session_id.clone(),
        owner: principal.clone(),
        token,
        lease: inner.lease.duration,
        message_id: None,
    };
    let start = match with_retry(|| inner.sessions.claim(&claim)).await? {
        ClaimOutcome::Claimed(start) => *start,
        ClaimOutcome::Busy => return Err(CompactError::Busy),
        ClaimOutcome::NotFound => return Err(CompactError::NotFound),
    };
    let lease = Lease {
        session_id: session_id.clone(),
        token,
    };
    let window = Some(config.profile().window);
    let cancel = TurnCancel::child_of(&inner.shutdown);
    let beat = beating(&inner, &lease, &cancel);
    let prepared = async {
        let history = history(&start).map_err(CompactError::Unreadable)?;
        let host = std::panic::AssertUnwindSafe(prepared_by_host(&inner, turn)).catch_unwind();
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(match cancel.reason() {
                Some(CancelReason::Superseded) => CompactError::Busy,
                _ => CompactError::ShuttingDown,
            }),
            prepared = host => match prepared {
                Ok(Ok((_, setup))) => Ok((history, setup)),
                Ok(Err(refusal)) => Err(CompactError::Host(refusal)),
                Err(_) => {
                    tracing::error!(%session_id, "the host panicked preparing a compaction");
                    Err(CompactError::Internal)
                }
            },
        }
    }
    .await;
    let (history, setup) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            drop(beat);
            release(&inner, &lease).await;
            return Err(error);
        }
    };
    let compacted = drawboy::compact(
        &transport,
        &setup.directives,
        &setup.policy,
        &setup.system_prompt,
        &history,
    )
    .await;
    drop(beat);
    let Some(compacted) = compacted else {
        release(&inner, &lease).await;
        return Ok(Compaction {
            compacted: false,
            mode: None,
            memo: None,
            context: ContextGauge {
                occupancy: start.meta.occupancy,
                window,
            },
        });
    };
    let settled = settle(
        &inner,
        &lease,
        TurnCommit {
            base: start.meta.length,
            entries: Vec::new(),
            folds: vec![fold_row(&compacted.fold)],
            occupancy: Some(compacted.occupancy),
            active_groups: start.meta.active_groups.clone(),
        },
    )
    .await;
    if let Some(usage) = compacted.usage {
        let request = RequestUsage {
            purpose: RequestPurpose::Compaction,
            usage,
        };
        record_usage(&inner, &principal, &session_id, &config, &[request]).await;
    }
    match settled {
        Settled::Committed => Ok(Compaction {
            compacted: true,
            mode: Some(compacted.fold.mode),
            memo: compacted.fold.memo,
            context: ContextGauge {
                occupancy: Some(compacted.occupancy),
                window,
            },
        }),
        Settled::Superseded => Err(CompactError::Busy),
        Settled::Pending => Err(CompactError::Store(StoreError::Transient(
            "the fold is being saved in the background".to_owned(),
        ))),
        Settled::Failed => Err(CompactError::Store(StoreError::Permanent(
            "storage refused the fold".to_owned(),
        ))),
    }
}

pub(crate) async fn cancel(
    inner: &Arc<Inner>,
    principal: &Principal,
    session_id: &str,
    message_id: &str,
) -> Result<CancelOutcome, StoreError> {
    // Durable and owner-checked first; then the fast path — this replica's turn, or a broadcast
    // to the one running it (whose next renewal reads the durable request either way).
    let outcome = inner
        .sessions
        .request_cancel(principal, session_id, message_id)
        .await?;
    if outcome == CancelOutcome::Requested
        && !inner
            .turns
            .cancel(session_id, message_id, CancelReason::Cancelled)
        && let Err(error) = inner.relay.publish_cancel(session_id, message_id).await
    {
        tracing::warn!(%session_id, %error, "broadcasting a cancel failed; the turn's next renewal reads it");
    }
    Ok(outcome)
}

/// Where an answer went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerOutcome {
    /// The card waited here and has its answer.
    Delivered,
    /// Handed to the replica holding the card.
    Relayed,
}

/// Why an answer went nowhere.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AnswerError {
    #[error("no such session")]
    NotFound,
    /// No card with this id waits (answered already, or its turn ended).
    #[error("no such pending interaction")]
    Stale,
    /// It is no answer to this card, for the reason given: the card waits on.
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

fn invalid_answer(problem: InvalidAnswer) -> AnswerError {
    AnswerError::Invalid(problem.to_string())
}

/// The bytes an answer takes as it travels.
fn answer_len(answer: &InteractionAnswer) -> usize {
    serde_json::to_string(answer).map_or(0, |body| body.len())
}

pub(crate) async fn answer(
    inner: &Arc<Inner>,
    principal: &Principal,
    session_id: &str,
    interaction_id: &str,
    answer: InteractionAnswer,
) -> Result<AnswerOutcome, AnswerError> {
    check_id("the interaction id", interaction_id).map_err(AnswerError::Invalid)?;
    if answer_len(&answer) > inner.limits.max_answer_bytes {
        return Err(AnswerError::Invalid(format!(
            "the answer exceeds {} bytes",
            inner.limits.max_answer_bytes
        )));
    }
    let meta = inner
        .sessions
        .meta(principal, session_id)
        .await?
        .ok_or(AnswerError::NotFound)?;
    // The card the running turn journaled judges the answer on every replica alike — the one it
    // lands on may not be the one holding the card.
    let parked = meta
        .parked
        .filter(|parked| meta.turn_active && parked.id() == interaction_id)
        .ok_or(AnswerError::Stale)?;
    parked.check_answer(&answer).map_err(invalid_answer)?;
    match inner
        .broker
        .resolve(session_id, interaction_id, answer.clone())
    {
        Resolution::Delivered => Ok(AnswerOutcome::Delivered),
        Resolution::Refused(problem) => Err(invalid_answer(problem)),
        Resolution::NotHere => {
            let relayed = RelayedAnswer {
                session_id: session_id.to_owned(),
                interaction_id: interaction_id.to_owned(),
                answer,
            };
            match inner.relay.publish_answer(&relayed).await? {
                Published::Relayed => Ok(AnswerOutcome::Relayed),
                Published::NoReplicas => Err(AnswerError::Stale),
            }
        }
    }
}
