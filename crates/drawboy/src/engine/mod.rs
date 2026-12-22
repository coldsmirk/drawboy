//! The turn engine: one user turn, driven round by round.
//!
//! drawboy owns the tool loop. Each round is one provider request ([`crate::Transport`]) over the
//! transcript as replayed for the target model ([`crate::replay`]); its stream becomes protocol
//! frames and one assistant entry ([`round`]); its tool calls run one by one under the audit
//! invariants ([`calls`]). The engine never persists anything itself — it hands every durable
//! moment to the host's [`TurnJournal`] and returns the turn's entries on every exit:
//!
//! - **Record before execute.** Before a state-changing tool runs, the turn so far plus the
//!   pending call — recorded with the result-unknown outcome — is checkpointed; a checkpoint that
//!   cannot land stops the turn before the side effect. Every checkpoint is whole: the round's
//!   calls not run yet carry a not-executed result until a later checkpoint says otherwise.
//! - **Every exit commits.** Whatever ends the turn — the model finishing, a provider failure,
//!   the client leaving, a cancel, a lost lease — the returned entries are coherent: every call
//!   has exactly one result, and a cut-short round records its cause.
//! - **Retry only before output.** A transient provider failure is retried with backoff only
//!   while the failed request produced nothing the client saw; a context overflow is answered by
//!   folding the context once instead.
//! - **Folds between rounds only.** The context folds before a round's request when it would not
//!   fit ([`crate::compaction`]), and after the turn when it crossed the threshold.

mod calls;
mod round;
mod shaper;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rig::completion::ToolDefinition;
use rig::message::{Message, ToolName};
use serde_json::json;

use crate::compaction::{
    CompactionPolicy, ESTIMATE_BYTES_PER_TOKEN, FoldBudget, FoldPlan, FoldRecord,
    SummaryDirectives, estimate_entry_tokens, extend_ledger, plan_fold, summary_request,
};
use crate::failure::{FailureClass, ProviderFailure};
use crate::frame::{AbortReason, CompactionMode, FinishReason, Frame, TurnErrorCode, UsageSource};
use crate::interact::{Interaction, InteractionBroker};
use crate::replay::{ReplayInput, ReplayTarget, estimate_request_tokens, replay, request_bytes};
use crate::sink::{FrameSink, TurnCancel};
use crate::tool_set::{LOAD_TOOL_GROUP, ToolSet};
use crate::transcript::{
    AssistantEntry, Entry, InterruptReason, Origin, RoundEnd, ToolCallBlock, UserEntry, WireOrigin,
};
use crate::transport::{MIN_OUTPUT_TOKENS, RoundFinish, RoundRequest, Transport};
use crate::usage::TokenUsage;

use self::round::RoundBuilder;
use self::shaper::FrameShaper;

/// The output ceiling of the summarizer's memo.
const SUMMARY_MAX_TOKENS: u64 = 10_000;

/// A durable-moment sink the host implements (the host kit writes under the turn's lease).
#[async_trait]
pub trait TurnJournal: Send + Sync {
    /// Durably record the turn's entries so far — they replace the turn's previous checkpoint.
    async fn checkpoint(&self, entries: &[Entry]) -> JournalOutcome;
    /// Re-arm the turn's lease right before an approved tool runs: an approval can arrive long
    /// after the lease lapsed, and a tool must not run under a successor's claim.
    async fn renew_lease(&self) -> JournalOutcome;
    /// Durably record the card the turn is about to wait on, whole — before it is announced, so an
    /// answer landing on any replica is judged against it — or, with `None`, that it waits on none
    /// any more.
    async fn parked(&self, interaction: Option<&Interaction>) -> JournalOutcome;
}

/// What a journal write reported — the turn's go/no-go signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalOutcome {
    /// The write landed under the turn's lease.
    Recorded,
    /// Another turn claimed the session: this turn's record will be discarded, so it must stop.
    Superseded,
    /// The store could not be reached: no side effect may outrun its record, so the turn stops.
    Unavailable,
}

impl JournalOutcome {
    /// Why the turn must stop after this write, if it must.
    pub(crate) fn refusal(self) -> Option<InterruptReason> {
        match self {
            JournalOutcome::Recorded => None,
            JournalOutcome::Superseded => Some(InterruptReason::Superseded),
            JournalOutcome::Unavailable => Some(InterruptReason::AuditUnavailable),
        }
    }
}

/// A journal for hosts that keep no durable turn state (tests, one-shot embeddings).
#[derive(Clone, Copy, Debug, Default)]
pub struct NoJournal;

#[async_trait]
impl TurnJournal for NoJournal {
    async fn checkpoint(&self, _entries: &[Entry]) -> JournalOutcome {
        JournalOutcome::Recorded
    }

    async fn renew_lease(&self) -> JournalOutcome {
        JournalOutcome::Recorded
    }

    async fn parked(&self, _interaction: Option<&Interaction>) -> JournalOutcome {
        JournalOutcome::Recorded
    }
}

/// How provider failures are retried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Attempts per request, the first included.
    pub max_attempts: u32,
    /// The first retry's delay; each later one doubles it.
    pub base_delay: Duration,
    /// The longest delay, whatever the backoff or the provider's `Retry-After` asks.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_secs(2),
            max_delay: Duration::from_secs(30),
        }
    }
}

/// A turn's limits.
#[derive(Clone, Copy, Debug)]
pub struct TurnPolicy {
    /// Provider rounds per turn — the runaway guard.
    pub max_rounds: usize,
    /// The longest silence a provider stream may keep before the request counts as timed out.
    pub stall_timeout: Duration,
    pub retry: RetryPolicy,
    pub compaction: CompactionPolicy,
    /// Byte budget of one tool output as the model reads it.
    pub max_tool_output_bytes: usize,
    /// Bound on one summarization request.
    pub summary_timeout: Duration,
}

impl Default for TurnPolicy {
    fn default() -> Self {
        Self {
            max_rounds: 50,
            stall_timeout: Duration::from_secs(300),
            retry: RetryPolicy::default(),
            compaction: CompactionPolicy::default(),
            max_tool_output_bytes: 100_000,
            summary_timeout: Duration::from_secs(180),
        }
    }
}

/// The session as the model sees it before a turn.
#[derive(Clone, Debug, Default)]
pub struct History {
    /// The latest fold, when the session was compacted.
    pub fold: Option<FoldRecord>,
    /// The entries after the watermark (`fold.upto`), in order.
    pub tail: Vec<Entry>,
    /// The session's entry count — the position the turn's first entry takes.
    pub length: u32,
    /// Context occupancy after the previous turn, when known.
    pub occupancy: Option<Occupancy>,
}

impl History {
    fn watermark(&self) -> u32 {
        self.fold.as_ref().map_or(0, |fold| fold.upto)
    }
}

/// Everything a turn runs with.
pub struct TurnRequest {
    pub session_id: String,
    pub transport: Transport,
    /// The system prompt: the host's, plus drawboy's stable sections.
    pub system: String,
    /// The per-turn context document (it reflects "now" and is never persisted).
    pub context_document: Option<String>,
    pub history: History,
    pub user: UserEntry,
    pub tools: ToolSet,
    /// Tool groups the session already loaded (a loaded group stays loaded).
    pub active_groups: Vec<String>,
    pub policy: TurnPolicy,
    pub directives: SummaryDirectives,
}

/// A turn's channels to its host.
pub struct TurnChannels {
    pub frames: FrameSink,
    pub cancel: TurnCancel,
    pub journal: Arc<dyn TurnJournal>,
    pub broker: Arc<InteractionBroker>,
}

/// How a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    /// The turn reached a natural end (`Stop`, `Length`, `ContentFilter`, or `MaxRounds`).
    Finished(FinishReason),
    /// The turn was cut short.
    Interrupted(InterruptReason),
}

impl TurnEnd {
    /// The `finish` frame's reason.
    pub fn finish_reason(self) -> FinishReason {
        match self {
            TurnEnd::Finished(reason) => reason,
            TurnEnd::Interrupted(InterruptReason::ProviderError { .. }) => FinishReason::Error,
            TurnEnd::Interrupted(_) => FinishReason::Aborted,
        }
    }
}

/// Why a provider request was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestPurpose {
    /// One round of the turn.
    Round,
    /// A summarization for a fold.
    Compaction,
}

impl RequestPurpose {
    /// The purpose's stable name (what usage storage records).
    pub fn as_str(self) -> &'static str {
        match self {
            RequestPurpose::Round => "round",
            RequestPurpose::Compaction => "compaction",
        }
    }
}

/// One provider request's reported usage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestUsage {
    pub purpose: RequestPurpose,
    pub usage: TokenUsage,
}

/// How full the context is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Occupancy {
    pub tokens: u64,
    pub source: UsageSource,
}

/// What a turn leaves behind — on every exit.
#[derive(Clone, Debug)]
pub struct TurnOutcome {
    /// The turn's entries, its user entry first.
    pub entries: Vec<Entry>,
    /// The folds made during the turn, in order (the last one is the session's current fold).
    pub folds: Vec<FoldRecord>,
    pub end: TurnEnd,
    /// Every provider request's reported usage, in order.
    pub usage: Vec<RequestUsage>,
    /// Context occupancy after the turn.
    pub occupancy: Occupancy,
    /// The session's loaded tool groups after the turn.
    pub active_groups: Vec<String>,
}

/// Run one user turn to its end. Content frames and the failure frames flow to
/// `channels.frames`; the host emits `turn_start` before and `finish` after (once the outcome is
/// committed).
///
/// A tool set that has a fault ([`ToolSet::check`]) runs without the tool at fault: a host that
/// would refuse the turn checks first.
pub async fn run_turn(request: TurnRequest, channels: TurnChannels) -> TurnOutcome {
    if let Err(fault) = request.tools.check() {
        tracing::error!(session_id = %request.session_id, %fault, "a tool is left out of the turn");
    }
    let mut turn = Turn::new(request, channels);
    let end = turn.drive().await;
    turn.finish(end).await
}

/// The live state of one turn.
struct Turn {
    session_id: String,
    transport: Transport,
    system: String,
    context_document: Option<String>,
    tools: ToolSet,
    active_groups: BTreeSet<String>,
    policy: TurnPolicy,
    directives: SummaryDirectives,
    frames: FrameSink,
    cancel: TurnCancel,
    journal: Arc<dyn TurnJournal>,
    broker: Arc<InteractionBroker>,
    /// The latest fold (it moves when the turn folds).
    fold: Option<FoldRecord>,
    /// The model-visible tail: the history's entries after the watermark, then the turn's.
    tail: Vec<Entry>,
    /// The watermark: the absolute position of `tail[0]`.
    watermark: u32,
    /// Index in `tail` of the turn's first entry still in the context (its user entry, unless a
    /// fold took it out).
    turn_start: usize,
    /// The turn's entries a fold took out of the context. They are still the turn's: the
    /// transcript is append-only, so they checkpoint and commit with the rest.
    folded_turn: Vec<Entry>,
    /// Index in `tail` from which rounds replay natively (moves past every change of the
    /// request prefix: a fold, a tool-set change).
    native_from: usize,
    /// The tool set changed; the next request moves `native_from`.
    tools_changed: bool,
    folds: Vec<FoldRecord>,
    usage: Vec<RequestUsage>,
    /// The latest known occupancy and the tail length it covers.
    occupancy: Option<(Occupancy, usize)>,
    shaper: FrameShaper,
}

impl Turn {
    fn new(request: TurnRequest, channels: TurnChannels) -> Self {
        let watermark = request.history.watermark();
        let mut tail = request.history.tail;
        let occupancy = request.history.occupancy.map(|known| (known, tail.len()));
        tail.push(Entry::User(request.user));
        let turn_start = tail.len() - 1;
        Self {
            session_id: request.session_id,
            transport: request.transport,
            system: request.system,
            context_document: request.context_document,
            tools: request.tools,
            active_groups: request.active_groups.into_iter().collect(),
            policy: request.policy,
            directives: request.directives,
            frames: channels.frames,
            cancel: channels.cancel,
            journal: channels.journal,
            broker: channels.broker,
            fold: request.history.fold,
            tail,
            watermark,
            turn_start,
            folded_turn: Vec::new(),
            native_from: turn_start + 1,
            tools_changed: false,
            folds: Vec::new(),
            usage: Vec::new(),
            occupancy,
            shaper: FrameShaper::default(),
        }
    }

    /// The turn's own entries: those a fold took out of the context, then those still in it.
    fn turn_entries(&self) -> Cow<'_, [Entry]> {
        let in_context = &self.tail[self.turn_start..];
        if self.folded_turn.is_empty() {
            Cow::Borrowed(in_context)
        } else {
            Cow::Owned([self.folded_turn.as_slice(), in_context].concat())
        }
    }

    /// Why the turn must stop now, if it must: the host cancelled it, or the client left.
    fn stop_reason(&self) -> Option<InterruptReason> {
        if let Some(reason) = self.cancel.reason() {
            return Some(reason.into());
        }
        self.frames
            .is_closed()
            .then_some(InterruptReason::ClientGone)
    }

    /// Who produced a round: this turn's provider and model, and the wire the provider's
    /// terminal record named (a round that never got one replays canonically).
    fn origin(&self, wire: Option<WireOrigin>) -> Origin {
        Origin {
            provider: self.transport.provider().to_owned(),
            model: self.transport.model_id().to_owned(),
            wire,
        }
    }

    fn append_round(
        &mut self,
        content: Vec<crate::transcript::AssistantContent>,
        end: RoundEnd,
        usage: Option<TokenUsage>,
        wire: Option<WireOrigin>,
    ) {
        self.tail.push(Entry::Assistant(AssistantEntry {
            origin: self.origin(wire),
            content,
            end,
            usage,
        }));
    }

    async fn drive(&mut self) -> TurnEnd {
        // The user message is recorded before anything else happens.
        if let Some(reason) = self.checkpoint(None).await {
            return self.interrupt(reason, Vec::new()).await;
        }
        for _ in 0..self.policy.max_rounds {
            if let Some(reason) = self.stop_reason() {
                return self.interrupt(reason, Vec::new()).await;
            }
            match self.round().await {
                Ok(RoundResult::Replied(end)) => return TurnEnd::Finished(end),
                Ok(RoundResult::Called(calls)) => {
                    if let Err(reason) = self.run_calls(calls).await {
                        return self.interrupt(reason, Vec::new()).await;
                    }
                }
                Err((reason, partial)) => return self.interrupt(reason, partial).await,
            }
        }
        self.append_round(
            Vec::new(),
            RoundEnd::Interrupted {
                reason: InterruptReason::MaxRounds,
            },
            None,
            None,
        );
        TurnEnd::Finished(FinishReason::MaxRounds)
    }

    /// Record an interruption: the partial content of the round in flight (possibly none) under
    /// its cause, and a not-executed result for every call it had already streamed — every call
    /// keeps exactly one result.
    async fn interrupt(
        &mut self,
        reason: InterruptReason,
        partial: Vec<crate::transcript::AssistantContent>,
    ) -> TurnEnd {
        let calls: Vec<ToolCallBlock> = partial
            .iter()
            .filter_map(|content| match content {
                crate::transcript::AssistantContent::ToolCall(call) => Some(call.clone()),
                _ => None,
            })
            .collect();
        self.append_round(partial, RoundEnd::Interrupted { reason }, None, None);
        for call in &calls {
            self.record_not_executed(call).await;
        }
        TurnEnd::Interrupted(reason)
    }

    /// Checkpoint the turn so far (plus `pending`, a call recorded as result-unknown). `Some` is
    /// the reason the turn must stop.
    async fn checkpoint(&self, pending: Option<Entry>) -> Option<InterruptReason> {
        self.journal
            .checkpoint(&self.checkpoint_entries(pending))
            .await
            .refusal()
    }

    /// The turn's entries as a checkpoint records them: `pending` appended, then a not-executed
    /// result for every call of the running round still without one. A checkpoint is a whole
    /// transcript on its own — every call has exactly one result — because a process that dies
    /// right after it leaves exactly this behind; the next checkpoint replaces the placeholders
    /// with what happened.
    fn checkpoint_entries(&self, pending: Option<Entry>) -> Vec<Entry> {
        let mut entries = self.turn_entries().into_owned();
        entries.extend(pending);
        let answered: BTreeSet<&str> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::ToolResult(result) => Some(result.call_id.as_str()),
                _ => None,
            })
            .collect();
        let placeholders: Vec<Entry> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Assistant(round) => Some(round.tool_calls()),
                _ => None,
            })
            .flatten()
            .filter(|call| !answered.contains(call.call_id.as_str()))
            .map(|call| Entry::ToolResult(self.not_executed(call)))
            .collect();
        entries.extend(placeholders);
        entries
    }

    /// The tools the model may call this round: the core, the loaded groups' tools, and the group
    /// loader when groups exist — in a stable order.
    fn tool_definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions: Vec<ToolDefinition> = self
            .tools
            .tools
            .iter()
            .chain(
                self.tools
                    .groups
                    .iter()
                    .filter(|group| self.active_groups.contains(&group.id))
                    .flat_map(|group| group.tools.iter()),
            )
            .map(|tool| {
                ToolDefinition::new(
                    ToolName::new(&tool.name).expect("a ToolSet leaves out a tool with no name"),
                    self.tools.description(tool),
                    tool.schema.schema().clone(),
                )
            })
            .collect();
        if !self.tools.groups.is_empty() {
            definitions.push(self.loader_definition());
        }
        definitions
    }

    /// The group loader. Its description lists every group and never changes within a session,
    /// so loading a group changes the tool set once and the rest of the prefix not at all.
    fn loader_definition(&self) -> ToolDefinition {
        let catalog: String = self
            .tools
            .groups
            .iter()
            .map(|group| format!("- {}: {}\n", group.id, group.summary))
            .collect();
        let ids: Vec<&str> = self
            .tools
            .groups
            .iter()
            .map(|group| group.id.as_str())
            .collect();
        ToolDefinition::new(
            ToolName::new(LOAD_TOOL_GROUP).expect("the loader is named"),
            format!(
                "Load one group of additional tools. Only a small core is loaded up front; every \
                 other capability lives in a named group and MUST be loaded here before its tools \
                 can be called. Loading is instant, the group's tools become callable from your \
                 next step, and a loaded group stays loaded for the rest of the conversation. \
                 Groups:\n{catalog}"
            ),
            json!({
                "type": "object",
                "properties": {
                    "group": { "type": "string", "enum": ids, "description": "The tool group to load." },
                },
                "required": ["group"],
                "additionalProperties": false,
            }),
        )
    }

    fn render(&self) -> Vec<Message> {
        replay(&ReplayInput {
            system: &self.system,
            fold: self.fold.as_ref(),
            tail: &self.tail,
            turn_start: self.turn_start,
            native_from: self.native_from,
            context_document: self.context_document.as_deref(),
            target: ReplayTarget {
                provider: self.transport.provider(),
                model: self.transport.model_id(),
                vision: self.transport.profile().supports_vision,
            },
            max_tool_output_bytes: self.policy.max_tool_output_bytes,
        })
    }

    /// The prompt size of the next request: the better of the local estimate and the last
    /// known occupancy plus what was appended since.
    fn projected_prompt(&self, messages: &[Message], tools: &[ToolDefinition]) -> u64 {
        let estimate = estimate_request_tokens(messages, tools);
        match self.occupancy {
            Some((known, covered)) if covered <= self.tail.len() => estimate.max(
                known.tokens
                    + self.tail[covered..]
                        .iter()
                        .map(estimate_entry_tokens)
                        .sum::<u64>(),
            ),
            _ => estimate,
        }
    }

    fn over_budget(&self, messages: &[Message], tools: &[ToolDefinition]) -> bool {
        let window = u64::from(self.transport.profile().window);
        self.projected_prompt(messages, tools) > self.policy.compaction.threshold(window)
            || request_bytes(messages, tools) > self.policy.compaction.max_request_bytes
    }

    /// Whether the turn has shown any round output yet (a fold's seam goes before the user
    /// message until it has, after the output once it has).
    fn has_output(&self) -> bool {
        self.folded_turn
            .iter()
            .chain(&self.tail[self.turn_start..])
            .any(|entry| matches!(entry, Entry::Assistant(round) if round.is_visible()))
    }

    /// Build the next round's request, folding first when it would not fit.
    async fn prepare_request(&mut self) -> RoundRequest {
        if self.tools_changed {
            self.tools_changed = false;
            self.native_from = self.tail.len();
        }
        let tools = self.tool_definitions();
        let mut messages = self.render();
        if self.over_budget(&messages, &tools) && self.fold_now(self.fold_budget()).await {
            messages = self.render();
        }
        let prompt = self.projected_prompt(&messages, &tools);
        self.transport
            .round_request(messages, tools, prompt, &self.session_id)
    }

    /// One round: stream the request (retrying and overflow-folding as allowed), then settle
    /// what it produced.
    async fn round(
        &mut self,
    ) -> Result<RoundResult, (InterruptReason, Vec<crate::transcript::AssistantContent>)> {
        let mut request = self.prepare_request().await;
        let mut attempt = 0u32;
        let mut folded_for_overflow = false;
        loop {
            attempt += 1;
            let attempt_result = self.stream_attempt(&request).await;
            let (builder, failure) = match attempt_result {
                Attempt::Completed(builder) => return Ok(self.settle(builder).await),
                Attempt::Stopped(reason, mut builder) => {
                    // Best-effort: close the open block for a client still listening (a cancel).
                    let _ = builder.close(&self.frames, &mut self.shaper).await;
                    return Err((reason, builder.content));
                }
                Attempt::Failed(builder, failure) => (builder, failure),
            };
            if !builder.emitted {
                if failure.class == FailureClass::ContextOverflow && !folded_for_overflow {
                    folded_for_overflow = true;
                    // The estimate fell short of the provider's count: keep less this time.
                    let mut budget = self.fold_budget();
                    budget.keep_recent /= 2;
                    if self.fold_now(budget).await {
                        request = self.prepare_request().await;
                        // The fold, not a retry: the attempt does not count.
                        attempt -= 1;
                        continue;
                    }
                }
                if failure.class.is_transient() && attempt < self.policy.retry.max_attempts {
                    let delay = self.retry_delay(attempt, failure.retry_after);
                    let _ = self
                        .frames
                        .send(Frame::Retry {
                            attempt,
                            max_attempts: self.policy.retry.max_attempts,
                            delay_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                            code: failure.class,
                        })
                        .await;
                    tracing::warn!(session_id = %self.session_id, attempt, class = failure.class.code(), detail = %failure.detail, "provider request failed transiently; retrying");
                    if let Some(reason) = self.sleep_or_stop(delay).await {
                        return Err((reason, Vec::new()));
                    }
                    continue;
                }
            }
            tracing::error!(session_id = %self.session_id, class = failure.class.code(), status = ?failure.status, detail = %failure.detail, "provider request failed");
            let mut builder = builder;
            let _ = builder.close(&self.frames, &mut self.shaper).await;
            return Err((
                InterruptReason::ProviderError {
                    class: failure.class,
                },
                builder.content,
            ));
        }
    }

    /// The wait before retry number `attempt`: what the provider asked for, else exponential
    /// backoff from the base delay — capped either way.
    fn retry_delay(&self, attempt: u32, requested: Option<Duration>) -> Duration {
        let backoff = self
            .policy
            .retry
            .base_delay
            .saturating_mul(2u32.saturating_pow(attempt.saturating_sub(1)));
        requested
            .unwrap_or(backoff)
            .min(self.policy.retry.max_delay)
    }

    /// Wait out `delay` unless the turn must stop first.
    async fn sleep_or_stop(&self, delay: Duration) -> Option<InterruptReason> {
        tokio::select! {
            () = tokio::time::sleep(delay) => self.stop_reason(),
            () = self.cancel.cancelled() => self.stop_reason(),
            () = self.frames.closed() => Some(InterruptReason::ClientGone),
        }
    }

    /// One attempt at a round's request.
    async fn stream_attempt(&mut self, request: &RoundRequest) -> Attempt {
        let inline_think = self.transport.kind().profile().inline_think;
        let mut builder = RoundBuilder::new(inline_think);
        let mut stream = tokio::select! {
            biased;
            () = self.cancel.cancelled() => {
                let reason = self.stop_reason().unwrap_or(InterruptReason::Cancelled);
                return Attempt::Stopped(reason, builder);
            }
            () = self.frames.closed() => return Attempt::Stopped(InterruptReason::ClientGone, builder),
            // The first-token wait is a silence like any other.
            opened = tokio::time::timeout(self.policy.stall_timeout, self.transport.stream(request.clone())) => match opened {
                Ok(Ok(stream)) => stream,
                Ok(Err(failure)) => return Attempt::Failed(builder, failure),
                Err(_) => return Attempt::Failed(builder, self.stalled()),
            },
        };
        loop {
            let next = tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    let reason = self.stop_reason().unwrap_or(InterruptReason::Cancelled);
                    return Attempt::Stopped(reason, builder);
                }
                () = self.frames.closed() => return Attempt::Stopped(InterruptReason::ClientGone, builder),
                next = tokio::time::timeout(self.policy.stall_timeout, stream.next()) => next,
            };
            let event = match next {
                Err(_) => return Attempt::Failed(builder, self.stalled()),
                Ok(None) => break,
                Ok(Some(event)) => event,
            };
            if builder
                .apply(event, &self.frames, &mut self.shaper)
                .await
                .is_err()
            {
                return Attempt::Stopped(InterruptReason::ClientGone, builder);
            }
        }
        if builder.close(&self.frames, &mut self.shaper).await.is_err() {
            return Attempt::Stopped(InterruptReason::ClientGone, builder);
        }
        if !builder.finished {
            // No terminal record: the stream was cut, whatever it delivered.
            let failure = builder.failure.take().unwrap_or_else(|| {
                ProviderFailure::new(
                    FailureClass::Truncated,
                    "the provider stream ended without its terminal record",
                )
            });
            return Attempt::Failed(builder, failure);
        }
        if builder.has_unfinished_calls() {
            return Attempt::Failed(
                builder,
                ProviderFailure::new(
                    FailureClass::Truncated,
                    "the provider stream finished with a tool call it never completed",
                ),
            );
        }
        if let Some(failure) = &builder.failure {
            tracing::warn!(session_id = %self.session_id, class = failure.class.code(), detail = %failure.detail, "provider stream reported a recoverable error before completing");
        }
        if builder.is_empty() {
            return Attempt::Failed(
                builder,
                ProviderFailure::new(
                    FailureClass::EmptyResponse,
                    "the provider finished without producing any output",
                ),
            );
        }
        Attempt::Completed(builder)
    }

    /// The failure of a provider that stayed silent past the stall timeout.
    fn stalled(&self) -> ProviderFailure {
        ProviderFailure::new(
            FailureClass::Timeout,
            format!(
                "the provider sent nothing for {} ms",
                self.policy.stall_timeout.as_millis()
            ),
        )
    }

    /// Append a completed round and decide what happens next.
    async fn settle(&mut self, builder: RoundBuilder) -> RoundResult {
        if let Some(usage) = builder.usage {
            self.usage.push(RequestUsage {
                purpose: RequestPurpose::Round,
                usage,
            });
        }
        let calls = builder.tool_calls();
        let end = if !calls.is_empty() {
            RoundEnd::ToolUse
        } else {
            match builder.finish {
                Some(RoundFinish::Length) => RoundEnd::Length,
                Some(RoundFinish::ContentFilter) => RoundEnd::ContentFilter,
                _ => RoundEnd::Stop,
            }
        };
        self.append_round(builder.content, end.clone(), builder.usage, builder.wire);
        if let Some(usage) = builder.usage {
            let reported = Occupancy {
                tokens: usage.occupancy(),
                source: UsageSource::Reported,
            };
            self.occupancy = Some((reported, self.tail.len()));
        }
        if calls.is_empty() {
            let _ = self.shaper.end_step(&self.frames).await;
            RoundResult::Replied(match end {
                RoundEnd::Length => FinishReason::Length,
                RoundEnd::ContentFilter => FinishReason::ContentFilter,
                _ => FinishReason::Stop,
            })
        } else {
            RoundResult::Called(calls)
        }
    }

    /// How a fold sizes itself for this turn's model: what the window leaves beside the system
    /// prompt, the tools, and the context document ([`CompactionPolicy::budget`]).
    fn fold_budget(&self) -> FoldBudget {
        let mut prefix = vec![Message::system(&self.system)];
        prefix.extend(self.context_document.as_deref().map(Message::user));
        self.policy.compaction.budget(
            u64::from(self.transport.profile().window),
            estimate_request_tokens(&prefix, &self.tool_definitions()),
        )
    }

    /// Fold the tail now within `budget`. Returns whether the watermark moved; a tail with
    /// nothing to fold emits nothing.
    async fn fold_now(&mut self, budget: FoldBudget) -> bool {
        let Some(plan) = plan_fold(&self.tail, budget) else {
            return false;
        };
        let at = self.watermark
            + u32::try_from(if self.has_output() {
                self.tail.len()
            } else {
                self.turn_start
            })
            .expect("transcripts stay far below u32::MAX entries");
        if self.frames.send(Frame::CompactionStart).await.is_err() {
            return false;
        }
        let folded = tokio::select! {
            biased;
            () = self.cancel.cancelled() => None,
            () = self.frames.closed() => return false,
            folded = fold(
                &self.transport,
                &self.directives,
                &self.policy,
                self.fold.as_ref(),
                &self.tail,
                self.watermark,
                at,
                plan,
            ) => Some(folded),
        };
        let Some(folded) = folded else {
            let _ = self
                .frames
                .send(Frame::CompactionEnd {
                    mode: CompactionMode::Summary,
                    failed: true,
                    memo: None,
                })
                .await;
            return false;
        };
        if let Some(usage) = folded.usage {
            self.usage.push(RequestUsage {
                purpose: RequestPurpose::Compaction,
                usage,
            });
        }
        let cut = folded.cut;
        if cut > self.turn_start {
            self.folded_turn
                .extend_from_slice(&self.tail[self.turn_start..cut]);
        }
        self.tail.drain(..cut);
        self.turn_start = self.turn_start.saturating_sub(cut);
        self.native_from = self.tail.len();
        self.watermark = folded.record.upto;
        self.occupancy = None;
        let record = folded.record;
        let _ = self
            .frames
            .send(Frame::CompactionEnd {
                mode: record.mode,
                failed: false,
                memo: record.memo.clone(),
            })
            .await;
        self.fold = Some(record.clone());
        self.folds.push(record);
        let _ = self.frames.send(self.usage_frame()).await;
        true
    }

    /// The context gauge now: the known occupancy when it covers the whole tail (the last
    /// round's report, or the previous turn's gauge), else the local estimate of the next
    /// request.
    fn occupancy_now(&self) -> Occupancy {
        match self.occupancy {
            Some((known, covered)) if covered == self.tail.len() => known,
            _ => {
                let tools = self.tool_definitions();
                Occupancy {
                    tokens: estimate_request_tokens(&self.render(), &tools),
                    source: UsageSource::Estimated,
                }
            }
        }
    }

    fn usage_frame(&self) -> Frame {
        let occupancy = self.occupancy_now();
        Frame::Usage {
            used: occupancy.tokens,
            max: self.transport.profile().window,
            source: occupancy.source,
        }
    }

    /// Close the turn: the failure frame for an interruption, the post-turn fold, the gauge.
    async fn finish(mut self, end: TurnEnd) -> TurnOutcome {
        let _ = self.shaper.end_step(&self.frames).await;
        match end {
            TurnEnd::Interrupted(InterruptReason::ProviderError { class }) => {
                let _ = self
                    .frames
                    .send(Frame::Error {
                        code: TurnErrorCode::Provider(class),
                        message: class.message().to_owned(),
                    })
                    .await;
            }
            TurnEnd::Interrupted(reason) => {
                if let Some(reason) = abort_reason(reason) {
                    let _ = self.frames.send(Frame::Abort { reason }).await;
                }
            }
            TurnEnd::Finished(_) => {
                let window = u64::from(self.transport.profile().window);
                if self.occupancy_now().tokens > self.policy.compaction.threshold(window)
                    && !self.frames.is_closed()
                {
                    self.fold_now(self.fold_budget()).await;
                }
            }
        }
        let occupancy = self.occupancy_now();
        let _ = self.frames.send(self.usage_frame()).await;
        TurnOutcome {
            entries: self.turn_entries().into_owned(),
            folds: self.folds,
            end,
            usage: self.usage,
            occupancy,
            active_groups: self.active_groups.into_iter().collect(),
        }
    }
}

/// The `abort` frame's reason for an interruption (none for a gone client — nobody listens —
/// nor for a provider failure, which is an `error`).
fn abort_reason(reason: InterruptReason) -> Option<AbortReason> {
    match reason {
        InterruptReason::Cancelled => Some(AbortReason::Cancelled),
        InterruptReason::Superseded => Some(AbortReason::Superseded),
        InterruptReason::ToolTimeout => Some(AbortReason::ToolTimeout),
        InterruptReason::AuditUnavailable => Some(AbortReason::AuditUnavailable),
        InterruptReason::Shutdown => Some(AbortReason::Shutdown),
        InterruptReason::Internal => Some(AbortReason::Internal),
        InterruptReason::ClientGone
        | InterruptReason::MaxRounds
        | InterruptReason::ProviderError { .. } => None,
    }
}

enum RoundResult {
    /// The model replied without calling tools; the turn ends with this reason.
    Replied(FinishReason),
    /// The model called tools; they run next.
    Called(Vec<ToolCallBlock>),
}

enum Attempt {
    Completed(RoundBuilder),
    Failed(RoundBuilder, ProviderFailure),
    Stopped(InterruptReason, RoundBuilder),
}

/// What a manual compaction produced.
#[derive(Clone, Debug)]
pub struct Compacted {
    /// The new fold record (the session's current fold from now on).
    pub fold: FoldRecord,
    /// The context's estimated size after the fold (tools excluded — they are the next turn's).
    pub occupancy: Occupancy,
    /// The summarizer's reported usage.
    pub usage: Option<TokenUsage>,
}

/// Fold a session's context now (a manual compaction, between turns): the seam goes at the end
/// of the transcript. `None` when there is nothing to fold.
pub async fn compact(
    transport: &Transport,
    directives: &SummaryDirectives,
    policy: &TurnPolicy,
    system: &str,
    history: &History,
) -> Option<Compacted> {
    // Sized for the next turn's model: its tools are the next turn's, the system prompt is known.
    let budget = policy.compaction.budget(
        u64::from(transport.profile().window),
        estimate_request_tokens(&[Message::system(system)], &[]),
    );
    let plan = plan_fold(&history.tail, budget)?;
    let folded = fold(
        transport,
        directives,
        policy,
        history.fold.as_ref(),
        &history.tail,
        history.watermark(),
        history.length,
        plan,
    )
    .await;
    let remaining = &history.tail[folded.cut..];
    let messages = replay(&ReplayInput {
        system,
        fold: Some(&folded.record),
        tail: remaining,
        turn_start: remaining.len(),
        native_from: remaining.len(),
        context_document: None,
        target: ReplayTarget {
            provider: transport.provider(),
            model: transport.model_id(),
            vision: transport.profile().supports_vision,
        },
        max_tool_output_bytes: policy.max_tool_output_bytes,
    });
    Some(Compacted {
        occupancy: Occupancy {
            tokens: estimate_request_tokens(&messages, &[]),
            source: UsageSource::Estimated,
        },
        fold: folded.record,
        usage: folded.usage,
    })
}

/// A computed fold: the record, how many tail entries it covers, and the summarizer's usage.
pub(crate) struct Folded {
    pub record: FoldRecord,
    pub cut: usize,
    pub usage: Option<TokenUsage>,
}

/// Compute the fold `plan` chose for `tail` (the entries after `watermark`): the summarizer
/// writes the new memo (falling back to a truncation that keeps the previous memo when it fails),
/// and the ledger extends deterministically either way. `at` is the seam's display position.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fold(
    transport: &Transport,
    directives: &SummaryDirectives,
    policy: &TurnPolicy,
    previous: Option<&FoldRecord>,
    tail: &[Entry],
    watermark: u32,
    at: u32,
    plan: FoldPlan,
) -> Folded {
    let folded = &tail[..plan.cut];
    let ledger = extend_ledger(
        previous.map(|fold| fold.ledger.as_slice()).unwrap_or(&[]),
        folded,
    );
    let previous_memo = previous.and_then(|fold| fold.memo.clone());
    let upto =
        watermark + u32::try_from(plan.cut).expect("transcripts stay far below u32::MAX entries");
    let summarized = tokio::time::timeout(
        policy.summary_timeout,
        summarize(
            transport,
            directives,
            previous_memo.as_deref(),
            folded,
            plan,
        ),
    )
    .await;
    let (mode, memo, usage) = match summarized {
        Ok(Ok((memo, usage))) => (CompactionMode::Summary, Some(memo), usage),
        Ok(Err(failure)) => {
            tracing::warn!(class = failure.class.code(), detail = %failure.detail, "summarization failed; folding without a new memo");
            (CompactionMode::Truncate, previous_memo, None)
        }
        Err(_) => {
            tracing::warn!("summarization timed out; folding without a new memo");
            (CompactionMode::Truncate, previous_memo, None)
        }
    };
    Folded {
        record: FoldRecord {
            at,
            upto,
            mode,
            memo,
            ledger,
        },
        cut: plan.cut,
        usage,
    }
}

/// Summarize `folded` into a memo: one tool-less completion over the plaintext transcript, sized
/// to the model's window — the memo within the plan's ceiling, the request within what the
/// window leaves beside it. A memo the output cap cut off is retried once with a demand for
/// brevity, then refused — a truncated memo would silently lose the end of what it covers.
async fn summarize(
    transport: &Transport,
    directives: &SummaryDirectives,
    previous_memo: Option<&str>,
    folded: &[Entry],
    plan: FoldPlan,
) -> Result<(String, Option<TokenUsage>), ProviderFailure> {
    let cap = transport
        .profile()
        .max_output
        .map_or(SUMMARY_MAX_TOKENS, |max| {
            u64::from(max).min(SUMMARY_MAX_TOKENS)
        })
        .min(plan.memo_tokens)
        .max(MIN_OUTPUT_TOKENS);
    let system = directives.system_prompt.len() as u64 / ESTIMATE_BYTES_PER_TOKEN;
    let request_text = summary_request(
        previous_memo,
        folded,
        plan.splits_turn,
        u64::from(transport.profile().window).saturating_sub(cap + system),
    );
    let mut total = TokenUsage::default();
    for concise in [false, true] {
        let mut text = request_text.clone();
        if concise {
            text.push_str(
                " Your previous memo exceeded the output limit: write a tighter one that keeps \
                 every essential fact.",
            );
        }
        let completion = transport
            .complete(transport.summary_request(
                vec![
                    Message::system(&directives.system_prompt),
                    Message::user(text),
                ],
                cap,
            ))
            .await?;
        if let Some(usage) = completion.usage {
            total += usage;
        }
        if completion.finish == Some(RoundFinish::Length) {
            continue;
        }
        if completion.text.is_empty() {
            return Err(ProviderFailure::new(
                FailureClass::EmptyResponse,
                "the summarizer returned an empty memo",
            ));
        }
        return Ok((completion.text, (!total.is_empty()).then_some(total)));
    }
    Err(ProviderFailure::new(
        FailureClass::Truncated,
        "the memo exceeded the output limit twice",
    ))
}

#[cfg(test)]
mod tests;
