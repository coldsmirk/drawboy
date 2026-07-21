//! The turn orchestration: build the provider's rig client and agent, consume the multi-turn
//! streamed output, and convert it into protocol [`Frame`]s.
//!
//! Each provider's rig `Client` is a distinct concrete type that can't be boxed at runtime, so
//! [`with_provider_client!`] branches per provider to do "build client → assemble agent", while
//! the streaming consume loop is factored into the generic [`drive_stream`] (generic over
//! `CompletionModel`, touching only provider-agnostic stream items).
//!
//! **The abort-commit invariant.** rig owns the in-flight tool loop and only hands back the
//! turn's new messages with the terminal `FinalResponse` (never the prior history — appending is
//! the caller's contract). On any early exit — client disconnect (a frame send fails: the SSE
//! receiver is gone), a provider error, a stalled stream — the turn appends `user message +
//! every completed tool round + whatever reply text already streamed` instead. The tool rounds
//! matter most: a tool that already EXECUTED (an approved mutation, a live call) must never
//! vanish from the transcript — it is both the audit record and the model's only memory of
//! having done it, without which the next turn may repeat the side effect. A pending call whose
//! execution provably never began is dropped (an orphan tool_use is rejected by providers, and
//! there is no side effect to record); one whose executing poll the abort cancelled commits
//! closed with the result-unknown placeholder instead — so the conversation stays coherent and
//! a maybe-executed mutation never vanishes.
//!
//! The [`TurnCheckpoint`] hook extends that invariant across process death and store outages:
//! before a mutating tool executes, the pending call is durably recorded with a result-unknown
//! placeholder (rig's generator runs the tool only on the next stream poll, so the write is
//! strictly ordered before the side effect — record-before-execute, not record-after); after
//! every completed round, the real result overwrites it. A checkpoint that cannot land aborts
//! the turn: no side effect may outrun the store's ability to record it.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use rig::OneOrMany;
use rig::agent::{Agent, FinalResponse, MultiTurnStreamItem};
use rig::client::CompletionClient;
use rig::completion::CompletionModel;
use rig::message::{
    AssistantContent, Message, Reasoning, ToolCall, ToolResult, ToolResultContent, UserContent,
};
use rig::streaming::{StreamedAssistantContent, StreamedUserContent, StreamingChat};
use tokio::sync::mpsc;

use crate::AssistantError;
use crate::config::AssistantConfig;
use crate::frame::{Frame, UsageSource};
use crate::history::{
    clip_summary, estimate_text_tokens, estimate_tokens, reasoning_text, tool_result_is_denied,
    tool_result_is_error, tool_result_text,
};
use crate::interact::ExecutionCursor;
use crate::lexicon::Lexicon;
use crate::provider::with_provider_client;
use crate::think::{ThinkChunk, ThinkStream};
use crate::tool::ToolSet;

/// What a completed turn reports for the context gauge and the compaction decision: how many
/// tokens the conversation occupies (the final round's input + output — each round resends the
/// whole context, so the last one *is* the occupancy) and whether the number came from the
/// provider or a local estimate.
#[derive(Clone, Copy, Debug)]
pub struct TurnUsage {
    pub used: u64,
    pub source: UsageSource,
}

/// Max provider rounds (tool-call cycles) within one user turn — the runaway guard; a real
/// working round is typically well under ten calls.
pub const MAX_TOOL_TURNS: usize = 50;

/// How many times, within one turn, the model may call a not-yet-loaded tool and be handed
/// corrective feedback to retry (rig's invalid-tool-call budget). Deferred loading makes a stray
/// call to an unloaded group tool routine — especially from providers that emit parallel tool
/// calls — so the budget must cover legitimately loading several groups across a turn; past it
/// rig ends the turn with `UnknownToolCall` (the runaway guard against a model stuck naming a
/// tool that does not exist). Zero (rig's default) would make the very first stray call fatal.
const MAX_INVALID_TOOL_CALL_RETRIES: usize = 12;

/// What a [`TurnCheckpoint`] write reported — the turn loop's go/no-go signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckpointOutcome {
    /// The write landed under the turn's fence (or the host keeps no durable state — as
    /// persisted as that host gets). The turn proceeds.
    Persisted,
    /// The fence refused the write: another turn claimed the session after missed lease
    /// renewals. The turn must stop — a successor will discard its record, so running further
    /// side effects would make them invisible.
    Superseded,
    /// The store could not persist the write (outage; the host's retries exhausted). The turn
    /// must stop before its next side effect — no mutation may outrun its record.
    Unavailable,
}

/// A durable mid-turn checkpoint: invoked with the turn's messages so far — exactly what the
/// abort-commit would persist at that instant (user message, rounds, streamed text marked
/// interrupted) — after each completed tool round, and *before* a mutating tool executes (the
/// pending call rides along with an explicit result-unknown placeholder, overwritten by the
/// real result on the next checkpoint). The host writes them under the turn's fence. The
/// outcome is load-bearing, not advisory: anything but [`CheckpointOutcome::Persisted`] aborts
/// the turn before the next side effect — an executed mutation whose record cannot land would
/// be invisible to the audit trail and to the model's own memory alike.
pub type TurnCheckpoint = Arc<
    dyn Fn(Vec<Message>) -> Pin<Box<dyn Future<Output = CheckpointOutcome> + Send>> + Send + Sync,
>;

/// A checkpoint for hosts without turn durability (tests, one-shot embeddings): does nothing,
/// reports [`CheckpointOutcome::Persisted`] — such a host has no record for a mutation to
/// outrun, so the turn always proceeds.
pub fn no_checkpoint() -> TurnCheckpoint {
    Arc::new(|_| Box::pin(async { CheckpointOutcome::Persisted }))
}

/// The tool result recorded by a pre-execution intent checkpoint: read back only when the
/// process died mid-execution, in which case it is the honest verdict — the call was about to
/// run (or was running), and whether its side effect landed is genuinely unknown. Shaped as an
/// error-keyed tool result so the next turn's model treats the round as failed-unknown rather
/// than assuming success, and the UI renders it as a failure.
const INTENT_PLACEHOLDER: &str = r#"{"error":"the process was interrupted while this tool was executing; its side effect may or may not have happened — verify the current state before retrying"}"#;

/// No single stream event may take longer than this to arrive; a wedged upstream must not hold
/// the client's SSE connection open indefinitely.
const EVENT_STALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Wakeup coarseness for the pending-call poll while an interaction card is parked: the
/// allowance grows in lockstep with the live park, so near exhaustion the residual budget can
/// be arbitrarily small — waking at least this far apart (instead of chasing that moving edge)
/// keeps the loop from spinning. Parked time is never charged, so the coarseness costs nothing.
const PARKED_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Sampling temperature for providers that accept one (steadier for tool/config work; reasoning
/// models reject an explicit temperature and are skipped via their profile).
const CHAT_TEMPERATURE: f64 = 0.3;

/// Bound on the connectivity probe's single round trip.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Probe the configured provider with one minimal, tool-free completion — a settings page's
/// "test connection". Success means the credentials, endpoint, and model id all work end to
/// end; the error is display-ready, like every [`AssistantError::Provider`].
pub async fn probe_provider(
    config: &AssistantConfig,
    lexicon: &Lexicon,
) -> Result<(), AssistantError> {
    use rig::completion::Prompt;

    with_provider_client!(config.kind, ProviderClient => {
        let mut client_builder = <ProviderClient>::builder().api_key(config.api_key.clone());
        if let Some(url) = config.base_url.as_deref() {
            client_builder = client_builder.base_url(url);
        }
        let client = client_builder.build().map_err(|error| {
            AssistantError::Provider(Lexicon::fill(&lexicon.error_client_init, &[
                ("provider", config.kind.label()),
                ("error", &error.to_string()),
            ]))
        })?;

        let mut agent_builder = client
            .agent(&config.model)
            .preamble("You are a connectivity probe. Reply with the single word: OK");
        if sends_temperature(config) {
            agent_builder = agent_builder.temperature(0.0);
        }
        if let Some(params) = config.kind.extra_request_params(config.effective_context_window()) {
            agent_builder = agent_builder.additional_params(params);
        }

        match tokio::time::timeout(PROBE_TIMEOUT, agent_builder.build().prompt("ping")).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(AssistantError::Provider(Lexicon::fill(
                &lexicon.error_completion,
                &[("error", &error.to_string())],
            ))),
            Err(_) => Err(AssistantError::Stalled(PROBE_TIMEOUT.as_secs())),
        }
    })
}

/// Run one user turn to completion. `history` holds the assembled prior context (`user_message`
/// — possibly multimodal — is appended by this function); the turn only ever *appends* to it —
/// on success rig's new messages, on any abort the partial commit described in the module docs
/// (user message + completed tool rounds + streamed text) — so the caller can lift
/// `history[len_before..]` onto the stored transcript. Frames flow to `events` (a
/// [`Frame::Usage`] snapshot closes every successful turn); the receiver dropping cancels the
/// turn with [`AssistantError::ClientGone`]. `checkpoint` is awaited before every mutating tool
/// executes and after every completed tool round with the turn-so-far; a checkpoint that cannot
/// land aborts the turn (see [`TurnCheckpoint`]).
#[allow(clippy::too_many_arguments)]
pub async fn run_turn(
    config: &AssistantConfig,
    system: &str,
    context_document: Option<&str>,
    tools: ToolSet,
    history: &mut Vec<Message>,
    user_message: Message,
    events: &mpsc::Sender<Frame>,
    checkpoint: TurnCheckpoint,
    lexicon: &Lexicon,
) -> Result<TurnUsage, AssistantError> {
    // Which tools mutate (across the loaded set AND the deferred groups), the pending-call
    // poll budget, and the turn's interaction machinery — captured before the set is
    // consumed; drive_stream checkpoints an intent before any mutating tool executes, bounds
    // each pending-call poll by the budget minus parked time, and keeps the executing-call
    // cursor current.
    let mutating_tools = tools.mutating_tool_names();
    let max_tool_runtime = tools.max_tool_runtime();
    let interaction_pauses = tools.interaction_pauses();
    let execution_cursor = tools.execution_cursor();
    let (rig_tools, activation) = tools.into_rig_tools();

    with_provider_client!(config.kind, ProviderClient => {
        let mut client_builder = <ProviderClient>::builder().api_key(config.api_key.clone());
        if let Some(url) = config.base_url.as_deref() {
            client_builder = client_builder.base_url(url);
        }
        let client = match client_builder.build() {
            Ok(client) => client,
            // Even the earliest failure commits the user message (nothing has streamed yet, so
            // the partial reasoning and text are empty) — every exit of a turn goes through the
            // same commit point, and a fresh session's first message survives a misconfigured
            // client.
            Err(error) => {
                commit_partial_turn(history, user_message, "", "", Vec::new(), lexicon);
                return Err(AssistantError::Provider(Lexicon::fill(
                    &lexicon.error_client_init,
                    &[("provider", config.kind.label()), ("error", &error.to_string())],
                )));
            }
        };

        let mut agent_builder = client.agent(&config.model).preamble(system);
        if let Some(document) = context_document {
            agent_builder = agent_builder.context(document);
        }
        let mut agent_builder = agent_builder.tools(rig_tools);
        // Only send temperature where this model accepts one — a reasoning model rejects it and
        // the whole request 400s (see `sends_temperature`).
        if sends_temperature(config) {
            agent_builder = agent_builder.temperature(CHAT_TEMPERATURE);
        }
        // Provider-specific extra request params: Ollama's num_ctx, plus reasoning-on-and-up for
        // a reasoning model (OpenAI Responses `reasoning.effort`/`summary`).
        if let Some(params) = request_extra_params(config) {
            agent_builder = agent_builder.additional_params(params);
        }
        let agent = agent_builder.build();
        // Prime the deferred-group activation sink with the built agent's own tool server,
        // strictly before the stream is first polled: rig rebuilds the request from that server
        // every round, so a group loaded mid-turn is natively callable from the next round. The
        // paired recovery hook (present iff grouping is on) is handed to the stream so a stray
        // call to a not-yet-loaded tool retries with feedback instead of killing the turn.
        let recovery_hook = activation.map(|activation| {
            activation.sink.fill(agent.tool_server_handle.clone());
            activation.hook
        });
        let reported = drive_stream(
            agent,
            history,
            user_message,
            events,
            checkpoint,
            &mutating_tools,
            max_tool_runtime,
            interaction_pauses,
            execution_cursor,
            recovery_hook,
            lexicon,
        )
        .await?;

        // Close the turn with a context snapshot: the provider's own accounting when it reported
        // any, a byte-derived estimate (history + fixed per-turn overhead) otherwise.
        let usage = match reported {
            Some(used) => TurnUsage {
                used,
                source: UsageSource::Reported,
            },
            None => TurnUsage {
                used: estimate_tokens(history)
                    + estimate_text_tokens(system)
                    + context_document.map(estimate_text_tokens).unwrap_or(0),
                source: UsageSource::Estimated,
            },
        };
        // Best-effort: the turn's work is already committed, a gone client just misses the gauge.
        let _ = events
            .send(Frame::Usage {
                used: usage.used,
                max: config.effective_context_window(),
                source: usage.source,
            })
            .await;
        Ok(usage)
    })
}

/// Whether to send an explicit sampling temperature for this config's model. A reasoning model
/// rejects one outright (the request 400s) — and that is a per-MODEL property the provider-level
/// `ProviderProfile::sends_temperature` flag cannot express: OpenAI's reasoning flagship and its
/// classic chat models share one provider profile. Resolve it from the models.dev catalog (the
/// same source `request_extra_params` reads to turn reasoning on) when it knows the id; fall back
/// to the provider default for a model the catalog has never heard of.
pub(crate) fn sends_temperature(config: &AssistantConfig) -> bool {
    if let Some(model) =
        crate::catalog::catalog_lookup(config.kind, &config.model.to_ascii_lowercase())
        && model.reasoning
    {
        return false;
    }
    config.kind.sends_temperature()
}

/// The merged rig `additional_params` for a turn: the provider's static extras (Ollama's
/// `num_ctx`) plus reasoning-on-and-up when the configured model is a catalog-known reasoning
/// model (OpenAI's `reasoning.effort`/`summary`). Both are JSON objects; their keys are disjoint,
/// so a shallow merge is exact. `None` when neither applies.
fn request_extra_params(config: &AssistantConfig) -> Option<serde_json::Value> {
    let mut merged = serde_json::Map::new();

    if let Some(serde_json::Value::Object(extra)) = config
        .kind
        .extra_request_params(config.effective_context_window())
    {
        merged.extend(extra);
    }

    // A reasoning model (per the models.dev catalog) gets its thinking requested at the highest
    // effort the provider expresses; an unknown or non-reasoning model gets nothing.
    if let Some(model) =
        crate::catalog::catalog_lookup(config.kind, &config.model.to_ascii_lowercase())
        && model.reasoning
        && let Some(serde_json::Value::Object(reasoning)) = config
            .kind
            .reasoning_request_params(model.reasoning_effort_max.as_deref())
    {
        merged.extend(reasoning);
    }

    if merged.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(merged))
    }
}

/// Which kind of content block is open on the wire.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Text,
    Reasoning,
}

/// Shapes raw content into the protocol's block/step envelope: every text or reasoning delta
/// rides inside an id-addressed block (`b1`, `b2`, … per stream), every provider round inside a
/// `step_start`/`step_end` pair — the reducer appends by id, never by tail heuristics.
struct FrameShaper {
    next_block: usize,
    open: Option<(BlockKind, String)>,
    in_step: bool,
}

impl FrameShaper {
    fn new() -> Self {
        Self {
            next_block: 0,
            open: None,
            in_step: false,
        }
    }

    async fn ensure_step(&mut self, events: &mpsc::Sender<Frame>) -> Result<(), AssistantError> {
        if !self.in_step {
            self.in_step = true;
            send(events, Frame::StepStart).await?;
        }
        Ok(())
    }

    async fn close_block(&mut self, events: &mpsc::Sender<Frame>) -> Result<(), AssistantError> {
        if let Some((kind, id)) = self.open.take() {
            let frame = match kind {
                BlockKind::Text => Frame::TextEnd { id },
                BlockKind::Reasoning => Frame::ReasoningEnd { id },
            };
            send(events, frame).await?;
        }
        Ok(())
    }

    /// Emit one delta inside a block of `kind`, opening it (and the step) as needed and closing
    /// a block of the other kind first.
    async fn delta(
        &mut self,
        events: &mpsc::Sender<Frame>,
        kind: BlockKind,
        delta: String,
    ) -> Result<(), AssistantError> {
        self.ensure_step(events).await?;
        if self.open.as_ref().is_none_or(|(open, _)| *open != kind) {
            self.close_block(events).await?;
            self.next_block += 1;
            let id = format!("b{}", self.next_block);
            let frame = match kind {
                BlockKind::Text => Frame::TextStart { id: id.clone() },
                BlockKind::Reasoning => Frame::ReasoningStart { id: id.clone() },
            };
            send(events, frame).await?;
            self.open = Some((kind, id));
        }
        let id = self.open.as_ref().expect("block just opened").1.clone();
        let frame = match kind {
            BlockKind::Text => Frame::TextDelta { id, delta },
            BlockKind::Reasoning => Frame::ReasoningDelta { id, delta },
        };
        send(events, frame).await
    }

    /// A tool call is being announced: the step stays open, any open content block closes (the
    /// call sits between blocks, like the AI SDK's part ordering).
    async fn before_tool(&mut self, events: &mpsc::Sender<Frame>) -> Result<(), AssistantError> {
        self.ensure_step(events).await?;
        self.close_block(events).await
    }

    /// A provider round settled (its last pending call resolved, or the stream finished).
    async fn end_step(&mut self, events: &mpsc::Sender<Frame>) -> Result<(), AssistantError> {
        self.close_block(events).await?;
        if self.in_step {
            self.in_step = false;
            send(events, Frame::StepEnd).await?;
        }
        Ok(())
    }
}

/// Consume one multi-turn streamed output: text/reasoning deltas and tool calls/results become
/// protocol [`Frame`]s; `FinalResponse` commits rig's returned history; disconnects, provider
/// errors, and stalls funnel through the single partial-commit exit. Returns the tokens the
/// provider reported for the final round (`None` when it reported nothing).
#[allow(clippy::too_many_arguments)]
async fn drive_stream<M>(
    agent: Agent<M>,
    history: &mut Vec<Message>,
    user_message: Message,
    events: &mpsc::Sender<Frame>,
    checkpoint: TurnCheckpoint,
    mutating_tools: &std::collections::HashSet<String>,
    max_tool_runtime: Duration,
    interaction_pauses: crate::interact::InteractionPauses,
    execution_cursor: ExecutionCursor,
    recovery_hook: Option<crate::lazy::GroupRecoveryHook>,
    lexicon: &Lexicon,
) -> Result<Option<u64>, AssistantError>
where
    M: CompletionModel + 'static,
{
    // With deferred tool groups, attach the recovery hook and a retry budget so a stray call to
    // a not-yet-loaded tool becomes corrective feedback the model can act on, not a dead turn
    // (rig's no-hook default fails the whole turn on the first such call). Both builder arms
    // resolve to the same `StreamingResult`, so the stream type is uniform downstream.
    let mut stream = match recovery_hook {
        Some(hook) => {
            agent
                .stream_chat(user_message.clone(), history.clone())
                .with_hook(hook)
                .max_invalid_tool_call_retries(MAX_INVALID_TOOL_CALL_RETRIES)
                .multi_turn(MAX_TOOL_TURNS)
                .await
        }
        None => {
            agent
                .stream_chat(user_message.clone(), history.clone())
                .multi_turn(MAX_TOOL_TURNS)
                .await
        }
    };

    // Tool call id → name: rig's result items carry only the id, the UI wants the name.
    let mut call_names: HashMap<String, String> = HashMap::new();
    // Calls whose result has not arrived yet (keyed by rig's internal correlation id, in
    // announcement order — a Vec, so intent checkpoints render deterministically), and the
    // rounds that completed — the abort-commit's tool content (see the module docs).
    let mut pending_calls: Vec<(String, ToolCall)> = Vec::new();
    let mut completed_rounds: Vec<(ToolCall, ToolResult)> = Vec::new();
    // Assistant body text already streamed (reasoning excluded) — the partial-commit content.
    let mut partial_text = String::new();
    // Reasoning already streamed — committed alongside the text on an abort, so an interrupted
    // think survives restore exactly like an interrupted reply (PROTOCOL.md §6's one-shape
    // promise) and the model sees an interruption, not a question it never answered.
    let mut partial_reasoning = String::new();
    // Inline `<think>` splitter (MiniMax and many Ollama templates mix reasoning into the body).
    let mut think = ThinkStream::default();
    // The block/step envelope around raw deltas.
    let mut shaper = FrameShaper::new();
    let mut final_response: Option<FinalResponse> = None;
    let mut failure: Option<AssistantError> = None;
    // Whether the poll last entered was a pending-call poll — the poll rig executes the tool
    // inside. Any abort that leaves such a poll cancelled must commit the still-pending call
    // with the result-unknown placeholder (its side effect may have begun); an abort while no
    // such poll ran drops the call instead (execution provably never started). Assigned at the
    // head of every iteration, before any break can reach the post-loop read.
    let mut polled_while_pending;

    'outer: loop {
        // Between rounds (no call pending) a client disconnect is observed eagerly: the
        // receiver dropping resolves `closed()` and the turn aborts at once, instead of only
        // when the next frame send fails — otherwise a cancelled SSE would hold the turn lease
        // across the whole first-token wait. While a call IS pending, rig may be executing the
        // tool inside the very poll below, and cancelling that poll would drop the tool future
        // mid-side-effect — exactly the unrecorded-mutation hole the checkpoints close — so a
        // disconnect is acted on only once the round settles.
        polled_while_pending = !pending_calls.is_empty();
        let awaited = if !polled_while_pending {
            tokio::select! {
                biased;
                _ = events.closed() => None,
                next = tokio::time::timeout(EVENT_STALL_TIMEOUT, stream.next()) => Some(next.map_err(|_| ())),
            }
        } else {
            // The budget here is the TOOL's, not the stream's: rig executes the pending call
            // inside this poll, so the event-stall bound would cancel a legitimately long tool
            // mid-side-effect. Each tool's internal budget bounds the normal case; this ceiling
            // is the backstop against a hung tool renewing the session lease forever. Time
            // parked on an interaction card is NOT charged: a human decision has no deadline
            // (`await_user` self-cancels on disconnect), so the allowance below grows in
            // lockstep with a live park — expiry is reachable by actual execution time alone,
            // which is also what keeps the result-unknown abort record truthful (a timeout can
            // no longer fire while an unanswered approval card provably kept the tool from
            // starting).
            let poll_started = Instant::now();
            Some(loop {
                let allowance = max_tool_runtime + interaction_pauses.total();
                let Some(remaining) = allowance.checked_sub(poll_started.elapsed()) else {
                    break Err(());
                };
                let wait = if interaction_pauses.active() {
                    remaining.max(PARKED_POLL_INTERVAL)
                } else {
                    remaining
                };
                if let Ok(next) = tokio::time::timeout(wait, stream.next()).await {
                    break Ok(next);
                }
            })
        };
        let next = match awaited {
            None => {
                failure = Some(AssistantError::ClientGone);
                break;
            }
            Some(Ok(next)) => next,
            Some(Err(_)) => {
                failure = Some(if polled_while_pending {
                    AssistantError::ToolTimeout(max_tool_runtime.as_secs())
                } else {
                    AssistantError::Stalled(EVENT_STALL_TIMEOUT.as_secs())
                });
                break;
            }
        };
        let Some(item) = next else { break };
        match item {
            Ok(MultiTurnStreamItem::StreamAssistantItem(content)) => match content {
                StreamedAssistantContent::Text(text) => {
                    for chunk in think.push(&text.text) {
                        if let Err(error) = emit_chunk(
                            events,
                            &mut shaper,
                            &mut partial_reasoning,
                            &mut partial_text,
                            chunk,
                        )
                        .await
                        {
                            failure = Some(error);
                            break 'outer;
                        }
                    }
                }
                StreamedAssistantContent::ToolCall {
                    tool_call,
                    internal_call_id,
                } => {
                    call_names.insert(tool_call.id.clone(), tool_call.function.name.clone());
                    let name = tool_call.function.name.clone();
                    pending_calls.push((internal_call_id, tool_call.clone()));
                    // The cursor names the executing call for the interaction tools: rig runs a
                    // round's calls sequentially in announcement order, so the queue front is
                    // the one executing (see `ExecutionCursor`).
                    execution_cursor.announce(tool_call.id.clone());
                    if let Err(error) = shaper.before_tool(events).await {
                        failure = Some(error);
                        break;
                    }
                    if let Err(error) = send(
                        events,
                        Frame::ToolInputAvailable {
                            id: tool_call.id,
                            name: tool_call.function.name,
                            input: tool_call.function.arguments,
                        },
                    )
                    .await
                    {
                        failure = Some(error);
                        break;
                    }
                    // Intent before effect: rig's generator executes this call on the NEXT poll
                    // of the stream (it yields the call item, suspends, and runs the tool when
                    // resumed), so a checkpoint awaited here is durably ordered before the side
                    // effect. The pending call rides along with a result-unknown placeholder; a
                    // write that cannot land aborts the loop — the stream is dropped unpolled
                    // and the tool NEVER runs. Read-only tools skip the extra write.
                    if mutating_tools.contains(&name) {
                        match checkpoint(rendered_turn_with_pending(
                            &user_message,
                            &completed_rounds,
                            &pending_calls,
                            &partial_reasoning,
                            &partial_text,
                            lexicon,
                        ))
                        .await
                        {
                            CheckpointOutcome::Persisted => {}
                            CheckpointOutcome::Superseded => {
                                failure = Some(AssistantError::Superseded);
                                break;
                            }
                            CheckpointOutcome::Unavailable => {
                                failure = Some(AssistantError::AuditUnavailable);
                                break;
                            }
                        }
                    }
                }
                StreamedAssistantContent::Reasoning(reasoning) => {
                    let text = reasoning_text(&reasoning);
                    if !text.is_empty() {
                        // A discrete reasoning item is its own block; keep blocks apart in the
                        // committed form the way `reasoning_text` separates inner items.
                        if !partial_reasoning.is_empty() {
                            partial_reasoning.push('\n');
                        }
                        partial_reasoning.push_str(&text);
                        if let Err(error) = shaper.delta(events, BlockKind::Reasoning, text).await {
                            failure = Some(error);
                            break;
                        }
                    }
                }
                StreamedAssistantContent::ReasoningDelta { reasoning, .. }
                    if !reasoning.is_empty() =>
                {
                    partial_reasoning.push_str(&reasoning);
                    if let Err(error) = shaper.delta(events, BlockKind::Reasoning, reasoning).await
                    {
                        failure = Some(error);
                        break;
                    }
                }
                // Tool-arg deltas and other provider-internal items: not consumed by the UI
                // (tool input streaming is a reserved protocol extension).
                _ => {}
            },
            Ok(MultiTurnStreamItem::StreamUserItem(StreamedUserContent::ToolResult {
                tool_result,
                internal_call_id,
            })) => {
                execution_cursor.settle(&tool_result.id);
                if let Some(position) = pending_calls
                    .iter()
                    .position(|(id, _)| *id == internal_call_id)
                {
                    let (_, call) = pending_calls.remove(position);
                    completed_rounds.push((call, tool_result.clone()));
                    // Durable checkpoint BEFORE streaming on (and before the frame send below,
                    // whose failure aborts the loop): the round's side effect just became real,
                    // and a crash between here and the final commit must not erase its record.
                    // A write that cannot land aborts the turn — the executed round is already
                    // in `completed_rounds`, so the abort-commit (and its own retries) still
                    // carry it; what must not happen is MORE side effects piling onto a
                    // transcript that cannot be persisted.
                    match checkpoint(rendered_turn_with_pending(
                        &user_message,
                        &completed_rounds,
                        &pending_calls,
                        &partial_reasoning,
                        &partial_text,
                        lexicon,
                    ))
                    .await
                    {
                        CheckpointOutcome::Persisted => {}
                        CheckpointOutcome::Superseded => {
                            failure = Some(AssistantError::Superseded);
                            break;
                        }
                        CheckpointOutcome::Unavailable => {
                            failure = Some(AssistantError::AuditUnavailable);
                            break;
                        }
                    }
                }
                let text = tool_result_text(&tool_result.content);
                let name = call_names.get(&tool_result.id).cloned().unwrap_or_default();
                // Verdicts are judged on the full pre-clip text, by key — never a substring.
                let frame = if tool_result_is_denied(&text) {
                    Frame::ToolOutputDenied {
                        id: tool_result.id,
                        name,
                        summary: clip_summary(&text),
                    }
                } else if tool_result_is_error(&text) {
                    Frame::ToolOutputError {
                        id: tool_result.id,
                        name,
                        summary: clip_summary(&text),
                    }
                } else {
                    Frame::ToolOutputAvailable {
                        id: tool_result.id,
                        name,
                        summary: clip_summary(&text),
                    }
                };
                if let Err(error) = send(events, frame).await {
                    failure = Some(error);
                    break;
                }
                // The round settled: close the step so the next assistant content opens a new
                // one (the reducer's round separator).
                if pending_calls.is_empty()
                    && let Err(error) = shaper.end_step(events).await
                {
                    failure = Some(error);
                    break;
                }
            }
            // rig's terminal item — yielded once, then the stream ends.
            Ok(MultiTurnStreamItem::FinalResponse(response)) => {
                final_response = Some(response);
                break;
            }
            Ok(_) => {}
            Err(error) => {
                failure = Some(AssistantError::Provider(Lexicon::fill(
                    &lexicon.error_completion,
                    &[("error", &error.to_string())],
                )));
                break;
            }
        }
    }

    // Flush the `<think>` splitter's remainder (empty after a normal close; the reasoning tail
    // when a tag was left unclosed) so partial_text is complete on the abort path. A send
    // failure here is ignored — the commit below matters more than one last delta.
    if let Some(chunk) = think.finish() {
        let _ = emit_chunk(
            events,
            &mut shaper,
            &mut partial_reasoning,
            &mut partial_text,
            chunk,
        )
        .await;
    }
    // Close the block/step envelope on every exit; best-effort for the same reason.
    let _ = shaper.end_step(events).await;

    // A turn that ends cleanly but produced nothing at all — no reply text, no tool call — is a
    // dead end (an OpenAI-compatible relay handing back an empty stream is a common cause). Left
    // as a silent success it reads as the conversation vanishing mid-air; surface it as a
    // retryable error instead, routed through the same commit-and-return path as any failure.
    if failure.is_none() && partial_text.is_empty() && call_names.is_empty() {
        failure = Some(AssistantError::Provider(
            lexicon.error_empty_completion.clone(),
        ));
    }

    if let Some(error) = failure {
        if polled_while_pending && !pending_calls.is_empty() {
            // The abort cancelled a poll rig may have been executing the pending call inside (a
            // tool-budget expiry, or a stream failure racing the execution). Dropping the call
            // would erase the only record of a side effect that may have happened — and would
            // overwrite the intent checkpoint that recorded it. Commit it closed with the same
            // result-unknown placeholder instead.
            history.extend(rendered_turn_with_pending(
                &user_message,
                &completed_rounds,
                &pending_calls,
                &partial_reasoning,
                &partial_text,
                lexicon,
            ));
        } else {
            commit_partial_turn(
                history,
                user_message,
                &partial_reasoning,
                &partial_text,
                completed_rounds,
                lexicon,
            );
        }
        return Err(error);
    }

    // Normal completion: rig hands back this turn's NEW messages — the prompt plus the tool-loop
    // rounds, never the prior chat history (`FinalResponse::history()` is `new_messages`; rig's
    // own docs say to extend). Append them normalized (reasoning before the text it produced —
    // chat APIs return the two as sibling fields, so rig's content order is not stream order);
    // replacing here would silently discard every earlier turn. A missing history (defensive)
    // falls back to the same partial commit.
    match final_response.as_ref().and_then(FinalResponse::history) {
        Some(new_messages) => history.extend(new_messages.iter().map(reasoning_first)),
        None => commit_partial_turn(
            history,
            user_message,
            &partial_reasoning,
            &partial_text,
            completed_rounds,
            lexicon,
        ),
    }

    // Context occupancy = the final completion call's whole-request usage (each round resends
    // the entire context, so the last round is the truth). rig normalizes a zero usage to None;
    // the aggregate across rounds would overstate by the number of rounds, so it is never used.
    let reported = final_response.as_ref().and_then(|response| {
        response
            .completion_calls()
            .iter()
            .rev()
            .find_map(|call| call.usage)
            .map(|usage| usage.input_tokens + usage.output_tokens)
    });
    Ok(reported)
}

/// Push one frame to the client; a dropped receiver means the SSE connection is gone and the
/// turn stops (that drop is the cancellation signal — there is no other cancel channel).
async fn send(events: &mpsc::Sender<Frame>, frame: Frame) -> Result<(), AssistantError> {
    events
        .send(frame)
        .await
        .map_err(|_| AssistantError::ClientGone)
}

/// Emit one think-split chunk: reasoning into a reasoning block (and into `partial_reasoning`),
/// body into a text block (and into `partial_text`) — both abort-commit content.
async fn emit_chunk(
    events: &mpsc::Sender<Frame>,
    shaper: &mut FrameShaper,
    partial_reasoning: &mut String,
    partial_text: &mut String,
    chunk: ThinkChunk,
) -> Result<(), AssistantError> {
    if chunk.text.is_empty() {
        return Ok(());
    }
    if chunk.reasoning {
        partial_reasoning.push_str(&chunk.text);
        shaper.delta(events, BlockKind::Reasoning, chunk.text).await
    } else {
        partial_text.push_str(&chunk.text);
        shaper.delta(events, BlockKind::Text, chunk.text).await
    }
}

/// The abort-commit for exits where no pending call may have begun executing: persist the user
/// message, every tool round that completed (call + result, in order — an executed side effect
/// must stay in the transcript as its audit record and as the model's memory of having done
/// it), then whatever streamed — reasoning and reply text alike, the text marked with the
/// lexicon's interruption marker. A call whose result never arrived is dropped here because its
/// execution provably never started (rig runs a call only inside a later stream poll) — an
/// orphan tool_use would be rejected by providers, and there is no side effect to record. An
/// abort that cancelled a possibly-executing poll goes through [`rendered_turn_with_pending`]
/// instead. Text interleaving across rounds is not reconstructed — the rounds carry the
/// actions, the trailing message carries the think and the words.
fn commit_partial_turn(
    history: &mut Vec<Message>,
    user_message: Message,
    partial_reasoning: &str,
    partial_text: &str,
    completed_rounds: Vec<(ToolCall, ToolResult)>,
    lexicon: &Lexicon,
) {
    history.extend(rendered_turn(
        &user_message,
        &completed_rounds,
        partial_reasoning,
        partial_text,
        lexicon,
    ));
}

/// [`rendered_turn`] plus the calls still pending, each closed with the result-unknown
/// placeholder — the intent checkpoint's payload. Read back only after a mid-execution crash,
/// where "result unknown" is exactly the truth; in every live path the next checkpoint (real
/// result in hand) overwrites it.
fn rendered_turn_with_pending(
    user_message: &Message,
    completed_rounds: &[(ToolCall, ToolResult)],
    pending_calls: &[(String, ToolCall)],
    partial_reasoning: &str,
    partial_text: &str,
    lexicon: &Lexicon,
) -> Vec<Message> {
    if pending_calls.is_empty() {
        return rendered_turn(
            user_message,
            completed_rounds,
            partial_reasoning,
            partial_text,
            lexicon,
        );
    }
    let mut rounds = completed_rounds.to_vec();
    rounds.extend(pending_calls.iter().map(|(_, call)| {
        let placeholder = ToolResult {
            id: call.id.clone(),
            call_id: call.call_id.clone(),
            content: OneOrMany::one(ToolResultContent::text(INTENT_PLACEHOLDER)),
        };
        (call.clone(), placeholder)
    }));
    rendered_turn(
        user_message,
        &rounds,
        partial_reasoning,
        partial_text,
        lexicon,
    )
}

/// The turn-so-far in the abort-commit's shape — shared by [`commit_partial_turn`] and the
/// per-round [`TurnCheckpoint`] calls, so a checkpointed transcript reads exactly like an
/// aborted one would (the interruption marker is accurate precisely when a checkpoint is ever
/// read back: only a crash before the final commit leaves it standing).
fn rendered_turn(
    user_message: &Message,
    completed_rounds: &[(ToolCall, ToolResult)],
    partial_reasoning: &str,
    partial_text: &str,
    lexicon: &Lexicon,
) -> Vec<Message> {
    let mut messages = Vec::with_capacity(2 + completed_rounds.len() * 2);
    messages.push(user_message.clone());
    for (call, result) in completed_rounds {
        messages.push(Message::Assistant {
            id: None,
            content: OneOrMany::one(AssistantContent::ToolCall(call.clone())),
        });
        messages.push(Message::User {
            content: OneOrMany::one(UserContent::ToolResult(result.clone())),
        });
    }
    // A think interrupted before any reply text still commits — with the marker standing alone
    // as the text — so the restored view shows what the user watched stream, and the model sees
    // an interrupted reply, not an unanswered question to answer all over again.
    let trailing_text = if partial_text.is_empty() {
        (!partial_reasoning.is_empty()).then(|| lexicon.interruption_marker.clone())
    } else {
        Some(format!("{partial_text}\n{}", lexicon.interruption_marker))
    };
    if let Some(text) = trailing_text {
        let mut content = Vec::with_capacity(2);
        if !partial_reasoning.is_empty() {
            content.push(AssistantContent::Reasoning(Reasoning::new(
                partial_reasoning,
            )));
        }
        content.push(AssistantContent::text(text));
        messages.push(Message::Assistant {
            id: None,
            content: OneOrMany::many(content).expect("trailing content is non-empty"),
        });
    }
    messages
}

/// rig's final history carries each assistant message's content in provider-response order —
/// reply text first, reasoning after (chat APIs return the two as sibling fields, so arrival
/// order is lost). The stream showed the think before the words it produced; store it that way
/// too, so a restored session derives in the live order (PROTOCOL.md §6's one-shape promise).
fn reasoning_first(message: &Message) -> Message {
    let Message::Assistant { id, content } = message else {
        return message.clone();
    };
    let (reasoning, rest): (Vec<_>, Vec<_>) = content
        .clone()
        .into_iter()
        .partition(|item| matches!(item, AssistantContent::Reasoning(_)));
    if reasoning.is_empty() {
        return message.clone();
    }
    let ordered: Vec<AssistantContent> = reasoning.into_iter().chain(rest).collect();
    Message::Assistant {
        id: id.clone(),
        content: OneOrMany::many(ordered).expect("reordering preserves non-empty content"),
    }
}

#[cfg(test)]
mod tests {
    use rig::message::ToolFunction;

    use super::*;

    fn call(id: &str, name: &str) -> ToolCall {
        ToolCall::new(
            id.to_owned(),
            ToolFunction {
                name: name.to_owned(),
                arguments: serde_json::json!({ "key": "note-1" }),
            },
        )
    }

    fn result(id: &str, text: &str) -> ToolResult {
        ToolResult {
            id: id.to_owned(),
            call_id: None,
            content: OneOrMany::one(rig::message::ToolResultContent::text(text)),
        }
    }

    #[test]
    fn abort_commit_preserves_completed_tool_rounds() {
        let lexicon = Lexicon::default();
        let mut history = Vec::new();
        commit_partial_turn(
            &mut history,
            Message::user("do the thing"),
            "",
            "partly said",
            vec![(call("c1", "save_note"), result("c1", "{\"ok\":true}"))],
            &lexicon,
        );

        // user, assistant(tool_call), user(tool_result), assistant(interrupted text)
        assert_eq!(history.len(), 4);
        assert!(matches!(
            &history[1],
            Message::Assistant { content, .. }
                if matches!(content.first(), AssistantContent::ToolCall(c) if c.id == "c1")
        ));
        assert!(matches!(
            &history[2],
            Message::User { content }
                if matches!(content.first(), UserContent::ToolResult(r) if r.id == "c1")
        ));
        assert!(matches!(
            &history[3],
            Message::Assistant { content, .. }
                if matches!(content.first(), AssistantContent::Text(t)
                    if t.text.contains("partly said") && t.text.contains(&lexicon.interruption_marker))
        ));
    }

    #[test]
    fn abort_commit_without_rounds_stays_plain() {
        let mut history = Vec::new();
        commit_partial_turn(
            &mut history,
            Message::user("hello"),
            "",
            "",
            Vec::new(),
            &Lexicon::default(),
        );
        assert_eq!(history.len(), 1, "no empty assistant message is appended");
    }

    #[test]
    fn abort_commit_keeps_streamed_reasoning() {
        let lexicon = Lexicon::default();
        let mut history = Vec::new();
        commit_partial_turn(
            &mut history,
            Message::user("think about it"),
            "half a thought",
            "",
            Vec::new(),
            &lexicon,
        );

        // user, assistant(reasoning + the marker standing alone as the text): the interrupted
        // think survives restore and the model sees an interruption, not an open question.
        assert_eq!(history.len(), 2);
        let Some(Message::Assistant { content, .. }) = history.last() else {
            panic!("expected a trailing assistant message");
        };
        let items: Vec<AssistantContent> = content.clone().into_iter().collect();
        assert_eq!(items.len(), 2);
        assert!(matches!(
            &items[0],
            AssistantContent::Reasoning(reasoning)
                if reasoning_text(reasoning).contains("half a thought")
        ));
        assert!(matches!(
            &items[1],
            AssistantContent::Text(t) if t.text == lexicon.interruption_marker
        ));
    }

    #[test]
    fn final_history_normalization_puts_reasoning_before_text() {
        let message = Message::Assistant {
            id: None,
            content: OneOrMany::many(vec![
                AssistantContent::text("回答"),
                AssistantContent::Reasoning(Reasoning::new("思考")),
                AssistantContent::ToolCall(call("c9", "list_notes")),
            ])
            .expect("content"),
        };

        let Message::Assistant { content, .. } = reasoning_first(&message) else {
            panic!("an assistant message stays assistant");
        };
        let kinds: Vec<&'static str> = content
            .into_iter()
            .map(|item| match item {
                AssistantContent::Reasoning(_) => "reasoning",
                AssistantContent::Text(_) => "text",
                AssistantContent::ToolCall(_) => "tool",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["reasoning", "text", "tool"]);
    }

    #[tokio::test]
    async fn shaper_addresses_blocks_by_id_and_wraps_steps() {
        let (events, mut receiver) = mpsc::channel::<Frame>(32);
        let mut shaper = FrameShaper::new();
        shaper
            .delta(&events, BlockKind::Reasoning, "think".into())
            .await
            .unwrap();
        shaper
            .delta(&events, BlockKind::Text, "hello".into())
            .await
            .unwrap();
        shaper
            .delta(&events, BlockKind::Text, " world".into())
            .await
            .unwrap();
        shaper.end_step(&events).await.unwrap();
        drop(events);

        let mut frames = Vec::new();
        while let Some(frame) = receiver.recv().await {
            frames.push(frame);
        }
        assert_eq!(
            frames,
            vec![
                Frame::StepStart,
                Frame::ReasoningStart { id: "b1".into() },
                Frame::ReasoningDelta {
                    id: "b1".into(),
                    delta: "think".into()
                },
                Frame::ReasoningEnd { id: "b1".into() },
                Frame::TextStart { id: "b2".into() },
                Frame::TextDelta {
                    id: "b2".into(),
                    delta: "hello".into()
                },
                Frame::TextDelta {
                    id: "b2".into(),
                    delta: " world".into()
                },
                Frame::TextEnd { id: "b2".into() },
                Frame::StepEnd,
            ]
        );
    }
}
