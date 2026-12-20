//! One chat turn: validation, the lease, the engine, the commit.
//!
//! The turn runs in a task of its own — tracked, so shutdown waits for it — and everything that
//! touches the lease happens inside that task: the claim, the run, the commit. The caller only
//! awaits the start handshake, so a caller that goes away (a dropped HTTP request) can never
//! strand a lease between a claim and a commit. Every exit — the model finishing, a provider
//! failure, the client leaving, a cancel, a lost lease, a panic — commits before `finish`.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::Utc;
use drawboy::{
    AbortReason, AssistantConfig, AssistantEntry, Entry, FinishReason, FoldRecord, Frame,
    FrameSink, History, ImageType, InterruptReason, Lexicon, Occupancy, Origin, RequestUsage,
    RoundEnd, StoredEntry, Transport, TurnCancel, TurnChannels, TurnEnd, TurnRequest, UserContent,
    UserEntry, decode_entries, derive_title, encode_entries, run_turn,
};
use futures::FutureExt;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tracing::Instrument as _;
use uuid::Uuid;

use crate::host::{HostContext, HostObserver, TurnContext};
use crate::memory::MemoryTools;
use crate::principal::Principal;
use crate::providers::Unchosen;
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

/// Ceiling on a client-supplied id: ids are opaque, but they are persisted and echoed.
const MAX_ID_CHARS: usize = 128;

/// A message to answer.
#[derive(Clone, Debug, Default)]
pub struct ChatRequest {
    /// The session to continue — or, when the principal has none with this id, the id of a new
    /// one. Clients should mint new sessions' ids themselves: a send whose response was lost is
    /// then always reconcilable by reading the session. `None`: a new session with a server id.
    pub session_id: Option<String>,
    /// The message text. May be empty when attachments carry the content.
    pub message: String,
    pub attachments: Vec<Attachment>,
    /// The client's opaque context value (the host's [`crate::Host::context_document`] reads
    /// it). Untrusted.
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

/// One inline image.
#[derive(Clone, Debug)]
pub struct Attachment {
    /// The image's MIME type; it must agree with the bytes.
    pub media_type: String,
    /// The image, base64-encoded.
    pub data: String,
}

/// Why a turn did not start.
#[derive(Debug, thiserror::Error)]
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
struct Prepared {
    session_id: Option<String>,
    message_id: String,
    user: UserEntry,
    text: String,
    context: Option<Value>,
    host_context: HostContext,
    /// The words the turn is answered in, as the host chose them for its request.
    lexicon: Lexicon,
}

pub(crate) async fn start(
    inner: &Arc<Inner>,
    principal: &Principal,
    request: ChatRequest,
) -> Result<TurnStream, TurnRefusal> {
    if inner.shutdown.is_cancelled() {
        return Err(TurnRefusal::ShuttingDown);
    }
    let config = inner
        .providers
        .catalog()
        .await
        .map_err(TurnRefusal::Store)?
        .choose(request.model.as_deref())
        .map_err(|unchosen| match unchosen {
            Unchosen::Off => TurnRefusal::NotConfigured,
            Unchosen::NotOffered(id) => TurnRefusal::ModelUnavailable(id),
        })?;
    let lexicon = inner.host.lexicon(&request.host_context);
    let prepared = prepare(request, &config, &inner.limits, lexicon)?;
    let transport = Transport::connect(&config, &inner.http);
    let (sender, receiver) = mpsc::channel(FRAME_BUFFER);
    let (ready, handshake) = oneshot::channel();
    let task = TurnTask {
        inner: inner.clone(),
        principal: principal.clone(),
        prepared,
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

fn prepare(
    request: ChatRequest,
    config: &AssistantConfig,
    limits: &Limits,
    lexicon: Lexicon,
) -> Result<Prepared, TurnRefusal> {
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
        check_id("session_id", id)?;
    }
    let message_id = match request.message_id {
        Some(id) => {
            check_id("message_id", &id)?;
            id
        }
        None => Uuid::new_v4().to_string(),
    };
    if !request.attachments.is_empty() && !config.profile.supports_vision {
        return Err(invalid(format!(
            "the model '{}' does not accept images",
            config.model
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
        if encoded.len() > limits.max_attachment_bytes.div_ceil(3) * 4 {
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
    Ok(Prepared {
        session_id: request.session_id,
        user: UserEntry {
            message_id: message_id.clone(),
            content,
        },
        message_id,
        text,
        context: request.context,
        host_context: request.host_context,
        lexicon,
    })
}

/// Ids are opaque strings, but a client-supplied one is persisted and echoed: bounded, and free
/// of control characters.
fn check_id(field: &str, id: &str) -> Result<(), TurnRefusal> {
    if id.is_empty() || id.chars().count() > MAX_ID_CHARS || id.chars().any(char::is_control) {
        return Err(TurnRefusal::Invalid(format!(
            "{field} must be a non-empty string of at most {MAX_ID_CHARS} characters without control characters"
        )));
    }
    Ok(())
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
    config: &AssistantConfig,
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
            provider: config.kind.id().to_owned(),
            model: config.model.clone(),
            purpose: request.purpose,
            usage: request.usage,
            cost_usd: config
                .profile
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
    ready: Option<oneshot::Sender<Result<(), TurnRefusal>>>,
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
    prepared: Prepared,
    config: AssistantConfig,
    transport: Transport,
}

impl TurnTask {
    async fn run(
        self,
        sender: mpsc::Sender<Frame>,
        ready: oneshot::Sender<Result<(), TurnRefusal>>,
    ) {
        let inner = self.inner.clone();
        let frames = FrameSink::new(sender, FRAME_SEND_TIMEOUT);
        let recovery = Arc::new(Mutex::new(Recovery {
            ready: Some(ready),
            ..Recovery::default()
        }));
        let driven = std::panic::AssertUnwindSafe(self.drive(frames.clone(), recovery.clone()))
            .catch_unwind()
            .await;
        if driven.is_err() {
            recover(&inner, &recovery, &frames).await;
        }
    }

    async fn drive(self, frames: FrameSink, recovery: Arc<Mutex<Recovery>>) {
        let TurnTask {
            inner,
            principal,
            prepared,
            config,
            transport,
        } = self;
        let refuse = |refusal: TurnRefusal| {
            if let Some(ready) = recovery.lock().expect("recovery poisoned").ready.take() {
                let _ = ready.send(Err(refusal));
            }
        };

        // The lease: claim the session, or create it holding the lease.
        let token = Uuid::new_v4();
        let start = match claim_or_create(&inner, &principal, &prepared, token).await {
            Ok(start) => start,
            Err(refusal) => return refuse(refusal),
        };
        let session_id = start.meta.id.clone();
        let lease = Lease {
            session_id: session_id.clone(),
            token,
        };
        let base = start.meta.length;
        recovery.lock().expect("recovery poisoned").held = Some(Held {
            lease: lease.clone(),
            base,
            origin: Origin {
                provider: config.kind.id().to_owned(),
                model: config.model.clone(),
                wire: None,
            },
            occupancy: start.meta.occupancy,
            active_groups: start.meta.active_groups.clone(),
            journal: None,
        });

        // An unreadable transcript refuses the turn — it is never overwritten.
        let history = match history(&start) {
            Ok(history) => history,
            Err(error) => {
                tracing::error!(%session_id, %error, "a session's transcript cannot be read; refusing the turn");
                release(&inner, &lease).await;
                recovery.lock().expect("recovery poisoned").settled = true;
                return refuse(TurnRefusal::Unreadable(error));
            }
        };

        // The host's part: memory, context, tools.
        let turn = TurnContext {
            principal: principal.clone(),
            host_context: prepared.host_context,
            session_id: session_id.clone(),
            client_context: prepared.context,
        };
        frames.observe_with(Arc::new(HostObserver::new(
            inner.host.clone(),
            turn.clone(),
        )));
        let scope_key = inner.host.memory_scope_key(&turn);
        let (memory_policy, memory_block) = inner.memory.for_turn(scope_key.as_deref()).await;
        let memory_tools = MemoryTools::new(
            inner.memory.clone(),
            memory_policy,
            scope_key,
            session_id.clone(),
        );
        let tools = inner.host.tools(&turn, &memory_tools);
        // Memory is the stabler half of the per-turn context: it goes first.
        let context_document = match (memory_block, inner.host.context_document(&turn)) {
            (Some(memory), Some(environment)) => Some(format!("{memory}\n\n{environment}")),
            (memory, environment) => memory.or(environment),
        };

        let cancel = TurnCancel::child_of(&inner.shutdown);
        let _registration = inner
            .turns
            .register(&session_id, &prepared.message_id, cancel.clone());
        let journal = Arc::new(StoreJournal::new(
            inner.sessions.clone(),
            lease.clone(),
            base,
            inner.lease.duration,
            cancel.clone(),
        ));
        if let Some(held) = recovery.lock().expect("recovery poisoned").held.as_mut() {
            held.journal = Some(journal.clone());
        }
        let heartbeat = AbortOnDrop(tokio::spawn(
            heartbeat(
                inner.sessions.clone(),
                lease.clone(),
                inner.lease,
                cancel.clone(),
            )
            .in_current_span(),
        ));

        let _ = frames
            .send(Frame::TurnStart {
                session_id: session_id.clone(),
                message_id: prepared.message_id.clone(),
                position: base,
            })
            .await;
        if let Some(ready) = recovery.lock().expect("recovery poisoned").ready.take() {
            let _ = ready.send(Ok(()));
        }

        let outcome = run_turn(
            TurnRequest {
                session_id: session_id.clone(),
                transport,
                system: inner.host.system_prompt().to_owned(),
                context_document,
                history,
                user: prepared.user,
                tools,
                active_groups: start.meta.active_groups.clone(),
                policy: inner.policy,
                directives: inner.directives.clone(),
                lexicon: prepared.lexicon.clone(),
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

        let settled = settle(
            &inner,
            &lease,
            TurnCommit {
                base,
                entries: encode_entries(&outcome.entries),
                folds: outcome.folds.iter().map(fold_row).collect(),
                occupancy: Some(outcome.occupancy),
                active_groups: outcome.active_groups.clone(),
            },
        )
        .await;
        recovery.lock().expect("recovery poisoned").settled = true;

        let mut reason = outcome.end.finish_reason();
        match settled {
            Settled::Committed => {}
            Settled::Pending => {
                let _ = frames
                    .send(Frame::Error {
                        code: "commit_pending".to_owned(),
                        message: prepared.lexicon.commit_pending.clone(),
                    })
                    .await;
            }
            Settled::Failed => {
                let _ = frames
                    .send(Frame::Error {
                        code: "commit_failed".to_owned(),
                        message: prepared.lexicon.commit_failed.clone(),
                    })
                    .await;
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
        record_usage(&inner, &principal, &session_id, &config, &outcome.usage).await;
        let _ = frames.send(Frame::Finish { reason }).await;
    }
}

/// Take the session's lease: claim it, or create the session holding it.
async fn claim_or_create(
    inner: &Arc<Inner>,
    principal: &Principal,
    prepared: &Prepared,
    token: Uuid,
) -> Result<SessionStart, TurnRefusal> {
    if let Some(id) = &prepared.session_id {
        let claim = ClaimRequest {
            session_id: id.clone(),
            owner: principal.clone(),
            token,
            lease: inner.lease.duration,
            message_id: Some(prepared.message_id.clone()),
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
        id: prepared
            .session_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        owner: principal.clone(),
        title: derive_title(&prepared.text, &prepared.lexicon),
        token,
        lease: inner.lease.duration,
        message_id: prepared.message_id.clone(),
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

/// A turn task panicked (drawboy's own bug — host tools are isolated inside the engine): settle
/// its lease with what its last checkpoint recorded, marked as cut short.
async fn recover(inner: &Arc<Inner>, recovery: &Mutex<Recovery>, frames: &FrameSink) {
    tracing::error!("a turn task panicked; settling its lease");
    let (ready, held, settled, finish) = {
        let mut recovery = recovery.lock().expect("recovery poisoned");
        (
            recovery.ready.take(),
            recovery.held.take(),
            recovery.settled,
            recovery.finish,
        )
    };
    if let Some(ready) = ready {
        let _ = ready.send(Err(TurnRefusal::Internal));
    }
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
