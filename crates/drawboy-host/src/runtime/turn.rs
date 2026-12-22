//! One chat turn: validation, the lease, the engine, the commit.
//!
//! The turn runs in a task of its own — tracked, so shutdown waits for it — and everything that
//! touches the lease happens inside that task: the claim, the run, the commit. The caller only
//! awaits the start handshake, so a caller that goes away (a dropped HTTP request) can never
//! strand a lease between a claim and a commit. Every exit — the model finishing, a provider
//! failure, the client leaving, a cancel, a lost lease, a panic — commits before `finish`.
//!
//! Between the claim and the run the host prepares the turn, for as long as it takes: the lease is
//! renewed meanwhile, and a stop, or a client that leaves, ends the wait. A turn that ends there was
//! never one: nothing is recorded, and a session created for it is gone.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::Utc;
use drawboy::{
    AbortReason, AssistantEntry, CancelReason, CommitFailure, Entry, FinishReason, FoldRecord,
    Frame, FrameSink, History, ImageType, InterruptReason, ModelConfig, Occupancy, Origin,
    RequestUsage, RoundEnd, StoredEntry, ToolSetError, Transport, TurnCancel, TurnChannels,
    TurnEnd, TurnErrorCode, TurnOutcome, TurnRequest, UserContent, UserEntry, decode_entries,
    derive_title, encode_entries, run_turn,
};
use futures::FutureExt;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tracing::Instrument as _;
use uuid::Uuid;

use crate::host::{HostContext, HostObserver, TurnContext, TurnSetup};
use crate::principal::Principal;
use crate::providers::Unchosen;
use crate::refusal::HostRefusal;
use crate::runtime::journal::{AbortOnDrop, StoreJournal, heartbeat};
use crate::runtime::{Inner, Limits};
use crate::store::{
    ClaimOutcome, ClaimRequest, CompleteOutcome, FoldRow, Lease, NewSession, SessionStart,
    StoreError, TurnCommit, UsageRecord, with_retry,
};

/// Frames buffered between the turn and its reader.
const FRAME_BUFFER: usize = 64;

/// How long one frame may wait for a reader that stopped reading before the reader counts as
/// gone.
const FRAME_SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a commit storage could not take keeps being replayed (at the lease's renewal
/// cadence).
const COMMIT_REPLAY_FOR: Duration = Duration::from_secs(15 * 60);

/// A message to answer.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct ChatRequest {
    /// The session to continue — or, when the principal has none with this id, the id of a new
    /// one. Clients should mint new sessions' ids themselves: a send whose response was lost is
    /// then always reconcilable by reading the session. `None`: a new session with a server id.
    pub session_id: Option<String>,
    /// The message text. May be empty when attachments carry the content.
    pub message: String,
    pub attachments: Vec<Attachment>,
    /// The client's opaque context value (the host reads it as it prepares the turn:
    /// [`crate::TurnContext::client_context`]). Untrusted.
    pub context: Option<Value>,
    /// The client-minted id of this message — what send reconciliation compares. Minted here
    /// when absent.
    pub message_id: Option<String>,
    /// The model to answer with — a [`crate::ModelChoice`] id; `None`: the default.
    pub model: Option<String>,
    /// What the host established about the request ([`HostContext`]): the adapter's to set
    /// from the host's middleware, never from the request's body.
    pub host_context: HostContext,
}

impl ChatRequest {
    /// `message`, begun as a new conversation and answered by the default model.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }
}

/// One inline image.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Attachment {
    /// The image's MIME type; it must agree with the bytes.
    pub media_type: String,
    /// The image, base64-encoded.
    pub data: String,
}

impl Attachment {
    pub fn new(media_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self {
            media_type: media_type.into(),
            data: data.into(),
        }
    }
}

/// Why a turn did not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TurnRefusal {
    #[error("the assistant is not configured")]
    NotConfigured,
    /// The request names a model that is not offered (any longer).
    #[error("the model '{0}' is not offered")]
    ModelUnavailable(String),
    #[error("the assistant is shutting down")]
    ShuttingDown,
    /// The request is malformed or over a limit (display-ready).
    #[error("{0}")]
    Invalid(String),
    #[error("no such session")]
    NotFound,
    #[error("a turn is already running for this session")]
    Busy,
    /// The host refuses the turn, or failed to decide ([`crate::Host::prepare`]).
    #[error("{0}")]
    Host(HostRefusal),
    /// The host's tools cannot serve a turn ([`ToolSet::check`](drawboy::ToolSet::check)).
    #[error("the turn's tools are invalid: {0}")]
    InvalidTools(ToolSetError),
    /// The turn was stopped before it began.
    #[error("the turn was stopped before it began")]
    Cancelled,
    /// The session's stored transcript cannot be read by this build; nothing was written.
    #[error("the session's transcript cannot be read: {0}")]
    Unreadable(String),
    #[error(transparent)]
    Store(StoreError),
    #[error("the turn failed to start")]
    Internal,
}

/// A running turn's frames: the first is `turn_start`, the last `finish`. Dropping the stream is
/// the client leaving — the turn stops at its next step and still commits.
pub struct TurnStream {
    receiver: mpsc::Receiver<Frame>,
}

impl futures::Stream for TurnStream {
    type Item = Frame;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Frame>> {
        self.receiver.poll_recv(cx)
    }
}

/// A validated message.
struct ValidMessage {
    session_id: Option<String>,
    message_id: String,
    user: UserEntry,
    text: String,
    context: Option<Value>,
    host_context: HostContext,
}

pub(crate) async fn start(
    inner: &Arc<Inner>,
    principal: &Principal,
    request: ChatRequest,
) -> Result<TurnStream, TurnRefusal> {
    if inner.shutdown.is_cancelled() {
        return Err(TurnRefusal::ShuttingDown);
    }
    inner.start_listening();
    let config = inner
        .models
        .catalog()
        .await
        .map_err(TurnRefusal::Store)?
        .choose(request.model.as_deref())
        .map_err(|unchosen| match unchosen {
            Unchosen::Off => TurnRefusal::NotConfigured,
            Unchosen::NotOffered(id) => TurnRefusal::ModelUnavailable(id),
        })?;
    let message = validate(request, &config, &inner.limits)?;
    let transport = Transport::connect(&config, &inner.http);
    let (sender, receiver) = mpsc::channel(FRAME_BUFFER);
    let (ready, handshake) = oneshot::channel();
    let task = TurnTask {
        inner: inner.clone(),
        principal: principal.clone(),
        message,
        config,
        transport,
    };
    inner.tasks.spawn(task.run(sender, ready).in_current_span());
    match handshake.await {
        Ok(Ok(())) => Ok(TurnStream { receiver }),
        Ok(Err(refusal)) => Err(refusal),
        Err(_) => Err(TurnRefusal::Internal),
    }
}

fn validate(
    request: ChatRequest,
    config: &ModelConfig,
    limits: &Limits,
) -> Result<ValidMessage, TurnRefusal> {
    let invalid = |message: String| TurnRefusal::Invalid(message);
    let text = request.message.trim().to_owned();
    if text.is_empty() && request.attachments.is_empty() {
        return Err(invalid("the message is empty".to_owned()));
    }
    if text.chars().count() > limits.max_message_chars {
        return Err(invalid(format!(
            "the message exceeds {} characters",
            limits.max_message_chars
        )));
    }
    if let Some(id) = &request.session_id {
        drawboy::check_id("session_id", id).map_err(|problem| invalid(problem.to_string()))?;
    }
    let message_id = match request.message_id {
        Some(id) => {
            drawboy::check_id("message_id", &id).map_err(|problem| invalid(problem.to_string()))?;
            id
        }
        None => Uuid::new_v4().to_string(),
    };
    if !request.attachments.is_empty() && !config.profile().supports_vision {
        return Err(invalid(format!(
            "the model '{}' does not accept images",
            config.model()
        )));
    }
    if request.attachments.len() > limits.max_attachments {
        return Err(invalid(format!(
            "at most {} images per message",
            limits.max_attachments
        )));
    }
    let mut content = Vec::with_capacity(request.attachments.len() + 1);
    for attachment in &request.attachments {
        let declared = ImageType::from_mime(&attachment.media_type).ok_or_else(|| {
            invalid(format!(
                "unsupported image type '{}' (PNG, JPEG, WebP, or GIF)",
                attachment.media_type
            ))
        })?;
        let encoded = attachment.data.trim();
        if encoded.len() > limits.max_attachment_bytes.div_ceil(3).saturating_mul(4) {
            return Err(invalid(format!(
                "an image exceeds {} bytes",
                limits.max_attachment_bytes
            )));
        }
        let bytes = BASE64
            .decode(encoded)
            .map_err(|_| invalid("an image is not valid base64".to_owned()))?;
        if bytes.is_empty() {
            return Err(invalid("an image is empty".to_owned()));
        }
        if bytes.len() > limits.max_attachment_bytes {
            return Err(invalid(format!(
                "an image exceeds {} bytes",
                limits.max_attachment_bytes
            )));
        }
        match ImageType::sniff(&bytes) {
            Some(actual) if actual == declared => {}
            Some(actual) => {
                return Err(invalid(format!(
                    "an image declared as {} is {}",
                    declared.mime(),
                    actual.mime()
                )));
            }
            None => return Err(invalid(format!("an image is not {}", declared.mime()))),
        }
        content.push(UserContent::Image {
            media_type: declared,
            data: BASE64.encode(&bytes),
        });
    }
    if !text.is_empty() {
        content.push(UserContent::Text { text: text.clone() });
    }
    Ok(ValidMessage {
        session_id: request.session_id,
        user: UserEntry {
            message_id: message_id.clone(),
            content,
        },
        message_id,
        text,
        context: request.context,
        host_context: request.host_context,
    })
}

/// The session as the engine reads it, from what a claim returned.
pub(crate) fn history(start: &SessionStart) -> Result<History, String> {
    let fold = start
        .fold
        .as_ref()
        .map(|row| FoldRecord::decode(&row.record))
        .transpose()
        .map_err(|error| error.to_string())?;
    let watermark = start.fold.as_ref().map_or(0, |row| row.upto);
    let tail =
        decode_entries(&start.tail, watermark as usize).map_err(|error| error.to_string())?;
    if watermark as usize + tail.len() != start.meta.length as usize {
        return Err(format!(
            "the store returned {} entries after the watermark {watermark}, but the session holds {}",
            tail.len(),
            start.meta.length
        ));
    }
    Ok(History {
        fold,
        tail,
        length: start.meta.length,
        occupancy: start.meta.occupancy,
    })
}

/// A fold record as the store keeps it.
pub(crate) fn fold_row(fold: &FoldRecord) -> FoldRow {
    FoldRow {
        at: fold.at,
        upto: fold.upto,
        record: fold.encode(),
    }
}

/// How a turn's end landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Settled {
    Committed,
    /// A successor owns the session; the turn's commit was refused.
    Superseded,
    /// Storage is down; the commit replays in the background.
    Pending,
    /// Storage refused the commit; the last checkpoint stands.
    Failed,
}

/// Commit a lease's end — retried, then replayed in the background while storage is down.
pub(crate) async fn settle(inner: &Arc<Inner>, lease: &Lease, commit: TurnCommit) -> Settled {
    match with_retry(|| inner.sessions.complete(lease, &commit)).await {
        Ok(CompleteOutcome::Committed | CompleteOutcome::AlreadyCommitted) => Settled::Committed,
        Ok(CompleteOutcome::Superseded) => {
            tracing::warn!(session_id = %lease.session_id, "the commit found the session taken over; it was discarded");
            Settled::Superseded
        }
        Err(error) if error.is_transient() => {
            tracing::error!(session_id = %lease.session_id, %error, "the commit failed; replaying it in the background");
            replay(inner, lease.clone(), commit);
            Settled::Pending
        }
        Err(error) => {
            tracing::error!(session_id = %lease.session_id, %error, "storage refused the commit; the last checkpoint stands");
            release(inner, lease).await;
            Settled::Failed
        }
    }
}

/// Keep replaying a commit storage could not take: until it lands, is fenced out, is refused, or
/// the replay horizon passes (fenced on the token, a replay can never overwrite a successor).
fn replay(inner: &Arc<Inner>, lease: Lease, commit: TurnCommit) {
    let store = inner.sessions.clone();
    let shutdown = inner.shutdown.clone();
    let every = inner.lease.renew_every;
    inner.tasks.spawn(async move {
        let deadline = tokio::time::Instant::now() + COMMIT_REPLAY_FOR;
        loop {
            let last_try = tokio::select! {
                () = tokio::time::sleep(every) => tokio::time::Instant::now() >= deadline,
                // Shutting down: one last try now.
                () = shutdown.cancelled() => true,
            };
            match store.complete(&lease, &commit).await {
                Ok(CompleteOutcome::Committed | CompleteOutcome::AlreadyCommitted) => {
                    tracing::info!(session_id = %lease.session_id, "a replayed commit landed");
                    return;
                }
                Ok(CompleteOutcome::Superseded) => {
                    tracing::warn!(session_id = %lease.session_id, "a replayed commit found the session taken over");
                    return;
                }
                Err(error) if error.is_transient() && !last_try => {}
                Err(error) => {
                    tracing::error!(session_id = %lease.session_id, %error, "giving up on a commit; the last checkpoint stands");
                    return;
                }
            }
        }
    }.in_current_span());
}

/// Release a lease without writing.
pub(crate) async fn release(inner: &Arc<Inner>, lease: &Lease) {
    if let Err(error) = with_retry(|| inner.sessions.release(lease)).await {
        tracing::warn!(session_id = %lease.session_id, %error, "releasing a lease failed; it lapses on its own");
    }
}

/// Record the requests' usage (best effort: accounting never fails a turn).
pub(crate) async fn record_usage(
    inner: &Arc<Inner>,
    principal: &Principal,
    session_id: &str,
    config: &ModelConfig,
    usage: &[RequestUsage],
) {
    if usage.is_empty() {
        return;
    }
    let recorded_at = Utc::now();
    let records: Vec<UsageRecord> = usage
        .iter()
        .map(|request| UsageRecord {
            session_id: session_id.to_owned(),
            owner: principal.clone(),
            provider: config.provider().to_owned(),
            model: config.model().to_owned(),
            purpose: request.purpose,
            usage: request.usage,
            cost_usd: config
                .profile()
                .pricing
                .as_ref()
                .map(|pricing| pricing.estimate(&request.usage)),
            recorded_at,
        })
        .collect();
    if let Err(error) = inner.usage.record(&records).await {
        tracing::warn!(%session_id, %error, "recording token usage failed");
    }
}

/// What the panic recovery needs to know about a turn in flight.
#[derive(Default)]
struct Recovery {
    held: Option<Held>,
    /// The lease's end was already settled.
    settled: bool,
    /// The `finish` reason, once the turn's end is settled.
    finish: Option<FinishReason>,
}

/// A held lease.
struct Held {
    lease: Lease,
    base: u32,
    origin: Origin,
    occupancy: Option<Occupancy>,
    active_groups: Vec<String>,
    journal: Option<Arc<StoreJournal>>,
}

struct TurnTask {
    inner: Arc<Inner>,
    principal: Principal,
    message: ValidMessage,
    config: ModelConfig,
    transport: Transport,
}

/// What answers the caller that asked for a turn: the turn runs, or why it does not.
type Handshake = oneshot::Sender<Result<(), TurnRefusal>>;

/// A turn as it runs: the session read, and what its host set it up with.
struct ReadyTurn {
    history: History,
    context: TurnContext,
    setup: TurnSetup,
}

impl TurnTask {
    async fn run(self, sender: mpsc::Sender<Frame>, ready: Handshake) {
        let inner = self.inner.clone();
        let frames = FrameSink::new(sender, FRAME_SEND_TIMEOUT);
        let recovery = Arc::new(Mutex::new(Recovery::default()));
        // A panic drops the handshake with the turn, which its caller reads as `Internal`.
        let driven =
            std::panic::AssertUnwindSafe(self.drive(frames.clone(), ready, recovery.clone()))
                .catch_unwind()
                .await;
        if driven.is_err() {
            recover(&inner, &recovery, &frames).await;
        }
    }

    async fn drive(self, frames: FrameSink, mut ready: Handshake, recovery: Arc<Mutex<Recovery>>) {
        let inner = &self.inner;
        // The lease: claim the session, or create it holding the lease.
        let token = Uuid::new_v4();
        let start = match claim_or_create(inner, &self.principal, &self.message, token).await {
            Ok(start) => start,
            Err(refusal) => {
                let _ = ready.send(Err(refusal));
                return;
            }
        };
        let lease = Lease {
            session_id: start.meta.id.clone(),
            token,
        };
        recovery.lock().expect("recovery poisoned").held = Some(self.held(&start, &lease));
        let cancel = TurnCancel::child_of(&inner.shutdown);
        let _registration =
            inner
                .turns
                .register(&lease.session_id, &self.message.message_id, cancel.clone());
        let heartbeat = beating(inner, &lease, &cancel);

        let prepared = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(stopped(&cancel)),
            // The caller left: nobody is there to hear why.
            () = ready.closed() => Err(TurnRefusal::Cancelled),
            prepared = self.prepare(&start) => prepared,
        };
        let turn = match prepared {
            Ok(turn) => turn,
            Err(refusal) => {
                drop(heartbeat);
                release(inner, &lease).await;
                recovery.lock().expect("recovery poisoned").settled = true;
                let _ = ready.send(Err(refusal));
                return;
            }
        };

        let journal = Arc::new(StoreJournal::new(
            inner.sessions.clone(),
            lease.clone(),
            start.meta.length,
            inner.lease.duration,
            cancel.clone(),
        ));
        if let Some(held) = recovery.lock().expect("recovery poisoned").held.as_mut() {
            held.journal = Some(journal.clone());
        }
        frames.observe_with(Arc::new(HostObserver::new(
            inner.host.clone(),
            turn.context,
        )));
        let _ = frames
            .send(Frame::TurnStart {
                session_id: lease.session_id.clone(),
                message_id: self.message.message_id.clone(),
                position: start.meta.length,
            })
            .await;
        let _ = ready.send(Ok(()));

        let outcome = run_turn(
            TurnRequest {
                session_id: lease.session_id.clone(),
                transport: self.transport.clone(),
                system: turn.setup.system_prompt,
                context_document: turn.setup.context_document,
                history: turn.history,
                user: self.message.user.clone(),
                tools: turn.setup.tools,
                active_groups: start.meta.active_groups.clone(),
                policy: turn.setup.turn_policy,
                directives: turn.setup.summary_directives,
            },
            TurnChannels {
                frames: frames.clone(),
                cancel,
                journal,
                broker: inner.broker.clone(),
            },
        )
        .await;
        drop(heartbeat);
        self.commit(&lease, start.meta.length, outcome, &frames, &recovery)
            .await;
    }

    /// What the panic recovery needs of the lease just taken.
    fn held(&self, start: &SessionStart, lease: &Lease) -> Held {
        Held {
            lease: lease.clone(),
            base: start.meta.length,
            origin: Origin {
                provider: self.config.provider().to_owned(),
                model: self.config.model().to_owned(),
                wire: None,
            },
            occupancy: start.meta.occupancy,
            active_groups: start.meta.active_groups.clone(),
            journal: None,
        }
    }

    /// Read the session, and ask the host what the turn runs with.
    async fn prepare(&self, start: &SessionStart) -> Result<ReadyTurn, TurnRefusal> {
        // An unreadable transcript refuses the turn — it is never overwritten.
        let history = history(start).map_err(TurnRefusal::Unreadable)?;
        let context = TurnContext {
            client_context: self.message.context.clone(),
            ..TurnContext::new(self.principal.clone(), start.meta.id.clone())
                .with_host_context(self.message.host_context.clone())
                .with_message(self.message.user.clone())
        };
        let (context, setup) = prepared_by_host(&self.inner, context)
            .await
            .map_err(TurnRefusal::Host)?;
        if let Err(fault) = setup.tools.check() {
            tracing::error!(session_id = %context.session_id, %fault, "the turn's tools are invalid; refusing the turn");
            return Err(TurnRefusal::InvalidTools(fault));
        }
        Ok(ReadyTurn {
            history,
            context,
            setup,
        })
    }

    /// Commit the turn, tell its client how that went, and end its stream.
    async fn commit(
        &self,
        lease: &Lease,
        base: u32,
        outcome: TurnOutcome,
        frames: &FrameSink,
        recovery: &Mutex<Recovery>,
    ) {
        let commit = TurnCommit {
            base,
            entries: encode_entries(&outcome.entries),
            folds: outcome.folds.iter().map(fold_row).collect(),
            occupancy: Some(outcome.occupancy),
            active_groups: outcome.active_groups.clone(),
        };
        let settled = settle(&self.inner, lease, commit).await;
        recovery.lock().expect("recovery poisoned").settled = true;

        let mut reason = outcome.end.finish_reason();
        match settled {
            Settled::Committed => {}
            Settled::Pending => {
                let _ = frames.send(commit_failure(CommitFailure::Pending)).await;
            }
            Settled::Failed => {
                let _ = frames.send(commit_failure(CommitFailure::Failed)).await;
                reason = FinishReason::Error;
            }
            Settled::Superseded => {
                if outcome.end != TurnEnd::Interrupted(InterruptReason::Superseded) {
                    let _ = frames
                        .send(Frame::Abort {
                            reason: AbortReason::Superseded,
                        })
                        .await;
                }
                reason = FinishReason::Aborted;
            }
        }
        recovery.lock().expect("recovery poisoned").finish = Some(reason);
        record_usage(
            &self.inner,
            &self.principal,
            &lease.session_id,
            &self.config,
            &outcome.usage,
        )
        .await;
        let _ = frames.send(Frame::Finish { reason }).await;
    }
}

/// Keep `lease` alive until the guard drops.
pub(crate) fn beating(inner: &Arc<Inner>, lease: &Lease, cancel: &TurnCancel) -> AbortOnDrop {
    let beat = heartbeat(
        inner.sessions.clone(),
        lease.clone(),
        inner.lease,
        cancel.clone(),
    );
    AbortOnDrop(tokio::spawn(beat.in_current_span()))
}

/// What a turn is refused with that was stopped before it began.
fn stopped(cancel: &TurnCancel) -> TurnRefusal {
    match cancel.reason() {
        Some(CancelReason::Shutdown) => TurnRefusal::ShuttingDown,
        Some(CancelReason::Superseded) => TurnRefusal::Busy,
        Some(CancelReason::Cancelled) | None => TurnRefusal::Cancelled,
    }
}

/// Ask the host what `turn` runs with, its memory read first: the block goes before the host's own
/// context document, being the stabler half of the two. A host that failed is told of here; its
/// caller learns only that it did.
pub(crate) async fn prepared_by_host(
    inner: &Inner,
    mut turn: TurnContext,
) -> Result<(TurnContext, TurnSetup), HostRefusal> {
    let asked = async {
        let mut memory_block = None;
        if let Some(memory) = &inner.memory {
            let (tools, block) = memory.for_turn(&turn).await?;
            turn.memory_tools = Some(tools);
            memory_block = block;
        }
        let mut setup = inner.host.prepare(&turn).await?;
        setup.context_document = match (memory_block, setup.context_document) {
            (Some(memory), Some(document)) => Some(format!("{memory}\n\n{document}")),
            (memory, document) => memory.or(document),
        };
        Ok::<_, HostRefusal>(setup)
    }
    .await;
    match asked {
        Ok(setup) => Ok((turn, setup)),
        Err(refusal) => {
            if let Some(error) = refusal.fault() {
                tracing::error!(session_id = %turn.session_id, error, "the host failed to prepare a turn");
            }
            Err(refusal)
        }
    }
}

/// The frame that says a turn's commit did not land.
fn commit_failure(failure: CommitFailure) -> Frame {
    let code = TurnErrorCode::Commit(failure);
    Frame::Error {
        code,
        message: code.message().to_owned(),
    }
}

/// Take the session's lease: claim it, or create the session holding it.
async fn claim_or_create(
    inner: &Arc<Inner>,
    principal: &Principal,
    message: &ValidMessage,
    token: Uuid,
) -> Result<SessionStart, TurnRefusal> {
    if let Some(id) = &message.session_id {
        let claim = ClaimRequest {
            session_id: id.clone(),
            owner: principal.clone(),
            token,
            lease: inner.lease.duration,
            message_id: Some(message.message_id.clone()),
        };
        match with_retry(|| inner.sessions.claim(&claim))
            .await
            .map_err(TurnRefusal::Store)?
        {
            ClaimOutcome::Claimed(start) => return Ok(*start),
            ClaimOutcome::Busy => return Err(TurnRefusal::Busy),
            ClaimOutcome::NotFound => {}
        }
    }
    let session = NewSession {
        id: message
            .session_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        owner: principal.clone(),
        title: derive_title(&message.text),
        token,
        lease: inner.lease.duration,
        message_id: message.message_id.clone(),
    };
    match with_retry(|| inner.sessions.create(&session))
        .await
        .map_err(TurnRefusal::Store)?
    {
        Some(meta) => Ok(SessionStart {
            meta,
            fold: None,
            tail: Vec::new(),
        }),
        // Another owner's id: indistinguishable from a missing session.
        None => Err(TurnRefusal::NotFound),
    }
}

/// A turn task panicked (the host's code preparing it, or drawboy's own bug — tools are isolated
/// inside the engine): settle its lease with what its last checkpoint recorded, marked as cut short.
async fn recover(inner: &Arc<Inner>, recovery: &Mutex<Recovery>, frames: &FrameSink) {
    tracing::error!("a turn task panicked; settling its lease");
    let (held, settled, finish) = {
        let mut recovery = recovery.lock().expect("recovery poisoned");
        (recovery.held.take(), recovery.settled, recovery.finish)
    };
    if let Some(reason) = finish {
        // The end was settled and reported; only the terminal frame is missing.
        let _ = frames.send(Frame::Finish { reason }).await;
        return;
    }
    let Some(held) = held else {
        return;
    };
    if !settled {
        let mut entries: Vec<StoredEntry> = held
            .journal
            .as_ref()
            .map(|journal| journal.last_checkpoint())
            .unwrap_or_default();
        if entries.is_empty() {
            release(inner, &held.lease).await;
        } else {
            entries.push(
                Entry::Assistant(AssistantEntry {
                    origin: held.origin,
                    content: Vec::new(),
                    end: RoundEnd::Interrupted {
                        reason: InterruptReason::Internal,
                    },
                    usage: None,
                })
                .encode(),
            );
            settle(
                inner,
                &held.lease,
                TurnCommit {
                    base: held.base,
                    entries,
                    folds: Vec::new(),
                    occupancy: held.occupancy,
                    active_groups: held.active_groups,
                },
            )
            .await;
        }
    }
    let _ = frames
        .send(Frame::Abort {
            reason: AbortReason::Internal,
        })
        .await;
    let _ = frames
        .send(Frame::Finish {
            reason: FinishReason::Aborted,
        })
        .await;
}
