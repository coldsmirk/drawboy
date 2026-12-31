//! A round's tool calls, run one at a time in call order under the audit invariants.
//!
//! Per call: resolve the tool (the group loader is the engine's own), prepare and check the
//! input, park for approval where the call asks for it (and re-arm the lease once approved),
//! durably record the intent of a state-changing call, run it within its budget, and record the
//! result. Every call ends with exactly one result entry and one frame that says what became of it.

use std::time::{Duration, Instant};

use futures::FutureExt;

use serde_json::{Value, json};

use crate::engine::Turn;
use crate::interact::{CallParks, Interaction, InteractionError, ParkSite, Verdict, ask_approval};
use crate::tool::{CallTurn, ToolContext, ToolEffect, ToolError, ToolOutput};
use crate::tool_set::{Approval, LOAD_TOOL_GROUP, RegisteredTool};
use crate::transcript::{
    DataPart, Entry, InterruptReason, ToolCallBlock, ToolImage, ToolOutcome, ToolResultEntry,
};
use crate::ui_message::ToolState;

/// What the model reads for a call that never ran.
const NOT_EXECUTED: &str = "the turn ended before this call ran; it was not executed";

/// What the model reads as the `outcome` of a call that may have happened, whoever says so.
const OUTCOME_UNKNOWN: &str =
    "unknown: it may have taken effect; verify the current state before calling again";

/// What the model reads for a denied approval the user gave no reason with. The denial is final.
const DENIED: &str = "The user declined this operation on the confirmation card. Do not retry \
                      it; ask the user in chat if a different approach is needed.";

/// What the model reads for a denied approval the user gave a `reason` with: the call as asked is
/// over, and their words say what comes next.
const DENIED_WITH_REASON: &str = "The user declined this operation on the confirmation card and \
                                  said the words in `reason` instead; it did not run. Treat them \
                                  as the user's latest message: if they ask for the operation \
                                  with a change, call the tool again with that change — a new \
                                  card asks them to confirm it; otherwise do what they say, and \
                                  never repeat the call unchanged.";

/// What the model reads for a read-only call that overran its budget.
const READ_TIMED_OUT: &str = "the tool did not finish within its time budget";

/// What the model reads for a call that crashed and changed nothing.
const CRASHED: &str = "the tool failed unexpectedly";

/// Wakeup coarseness while a call is parked on the user: the allowance grows in lockstep with the
/// park, so the wait re-evaluates at least this far apart instead of chasing a moving edge.
const PARKED_POLL: Duration = Duration::from_secs(1);

/// How one execution ended.
enum Execution {
    Done(Result<ToolOutput, ToolError>),
    /// The tool panicked (host code): the turn survives it.
    Crashed,
    TimedOut,
    Stopped(InterruptReason),
}

/// What a call came to.
struct Settlement {
    outcome: ToolOutcome,
    /// What the model reads of it.
    output: Value,
    /// What its view is given instead, where its tool says.
    display: Option<Value>,
    /// The images its tool gave beside the output.
    images: Vec<ToolImage>,
    /// Why the turn stops after it, where it does.
    stop: Option<InterruptReason>,
}

impl Settlement {
    fn new(outcome: ToolOutcome, output: Value) -> Self {
        Self {
            outcome,
            output,
            display: None,
            images: Vec::new(),
            stop: None,
        }
    }

    /// A call that failed with an error of drawboy's own.
    fn failed(error: &str) -> Self {
        Self::new(ToolOutcome::Failed, json!({ "error": error }))
    }

    /// A state-changing call whose end nobody saw.
    fn unseen() -> Self {
        Self::new(ToolOutcome::Unknown, json!({ "outcome": OUTCOME_UNKNOWN }))
    }

    /// A call its tool refused, or failed. Only one that `may_have_changed` something is unknown.
    fn erred(error: ToolError, may_have_changed: bool) -> Self {
        let unknown = may_have_changed && error.is_unknown();
        let (error, display) = error.into_parts();
        let settled = if unknown {
            Self::new(
                ToolOutcome::Unknown,
                json!({ "error": error, "outcome": OUTCOME_UNKNOWN }),
            )
        } else {
            Self::new(ToolOutcome::Failed, json!({ "error": error }))
        };
        Self { display, ..settled }
    }

    fn stopping(self, reason: InterruptReason) -> Self {
        Self {
            stop: Some(reason),
            ..self
        }
    }
}

impl Execution {
    fn settled(self, mutating: bool) -> Settlement {
        match self {
            Self::Done(Ok(output)) => {
                let (value, display, images) = output.into_parts();
                Settlement {
                    display,
                    images,
                    ..Settlement::new(ToolOutcome::Succeeded, value)
                }
            }
            Self::Done(Err(error)) => Settlement::erred(error, mutating),
            // A crash ends the call, not the turn: the model reads what became of it.
            Self::Crashed if mutating => Settlement::unseen(),
            Self::Crashed => Settlement::failed(CRASHED),
            Self::TimedOut if mutating => {
                Settlement::unseen().stopping(InterruptReason::ToolTimeout)
            }
            Self::TimedOut => Settlement::failed(READ_TIMED_OUT),
            // Only a read-only call is ever stopped mid-run: it changed nothing.
            Self::Stopped(reason) => {
                Settlement::new(ToolOutcome::NotExecuted, json!({ "error": NOT_EXECUTED }))
                    .stopping(reason)
            }
        }
    }
}

/// Whether a call whose input holds may run.
enum Clearance {
    Run,
    /// The user declined it, for a reason where they gave one.
    Denied {
        reason: Option<String>,
    },
    /// The turn must stop before it runs.
    Stop(InterruptReason),
}

/// The call's input as its tool takes it, or why it is refused: the schema's verdict, then
/// the tool's own on what a schema cannot judge — before the user is asked to approve a call that
/// would be refused anyway.
fn checked_input(tool: &RegisteredTool, call: &ToolCallBlock) -> Result<Value, ToolError> {
    let input = match &call.input {
        Value::Null => json!({}),
        input => input.clone(),
    };
    let judged = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let input = tool
            .schema
            .check(&call.name, tool.tool.prepare_input(input))
            .map_err(ToolError::failed)?;
        tool.tool.check_input(&input)?;
        Ok(input)
    }));
    judged.unwrap_or_else(|_| {
        tracing::error!(tool = %tool.name, "a tool panicked over its input");
        Err(ToolError::failed(CRASHED))
    })
}

impl Turn {
    /// Run the round's calls. `Err` is the reason the turn must stop; every call has a result
    /// either way.
    pub(super) async fn run_calls(
        &mut self,
        calls: Vec<ToolCallBlock>,
    ) -> Result<(), InterruptReason> {
        let mut calls = calls.into_iter();
        let mut stopped = None;
        for call in calls.by_ref() {
            if let Some(reason) = self.stop_reason() {
                self.record_not_executed(&call).await;
                stopped = Some(reason);
                break;
            }
            if let Err(reason) = self.run_call(&call).await {
                stopped = Some(reason);
                break;
            }
        }
        for call in calls {
            self.record_not_executed(&call).await;
        }
        let _ = self.shaper.end_step(&self.frames).await;
        match stopped {
            Some(reason) => {
                // The results recorded after the last checkpoint are best-effort now: the turn
                // stops, and its final commit carries them.
                Err(reason)
            }
            None => Ok(()),
        }
    }

    /// Run one call and record its result. `Err` is the reason the turn must stop after it.
    async fn run_call(&mut self, call: &ToolCallBlock) -> Result<(), InterruptReason> {
        if call.name == LOAD_TOOL_GROUP {
            let (outcome, output) = self.load_group(&call.input);
            self.record(ToolResultEntry::new(call, false, outcome, output))
                .await;
            return self.after_result().await;
        }
        let Some(tool) = self.lookup(&call.name) else {
            let output = self.unavailable(&call.name);
            self.record(ToolResultEntry::new(
                call,
                false,
                ToolOutcome::Failed,
                output,
            ))
            .await;
            return self.after_result().await;
        };
        let effect = tool.effect;
        let mutating = effect == ToolEffect::Mutating;
        let input = match checked_input(tool, call) {
            Ok(input) => input,
            // The call never ran: whatever its tool says, nothing changed.
            Err(refusal) => {
                let refused = Settlement::erred(refusal, false);
                return self
                    .settle_call(call, mutating, refused, Vec::new(), Vec::new())
                    .await;
            }
        };

        let parks = CallParks::default();
        let cleared = self.clear_to_run(call, &input, effect, &parks).await;
        match cleared {
            Clearance::Run => {}
            Clearance::Denied { reason } => {
                let output = match reason {
                    None => json!({ "error": DENIED }),
                    Some(reason) => json!({ "error": DENIED_WITH_REASON, "reason": reason }),
                };
                let denied = Settlement::new(ToolOutcome::Denied, output);
                return self
                    .settle_call(call, mutating, denied, parks.interactions(), Vec::new())
                    .await;
            }
            // Nothing has happened yet.
            Clearance::Stop(reason) => {
                self.record_stopped(call, &parks).await;
                return Err(reason);
            }
        }

        let turn = CallTurn {
            name: call.name.clone(),
            frames: self.frames.clone(),
            broker: self.broker.clone(),
            journal: self.journal.clone(),
            cancel: self.cancel.clone(),
            parks: parks.clone(),
        };
        let context = ToolContext::of_turn(call.call_id.clone(), self.session_id.clone(), turn);
        let execution = {
            let tool = self.lookup(&call.name).expect("resolved above");
            self.execute(tool, input, &context, &parks, mutating).await
        };
        let settled = execution.settled(mutating);
        self.settle_call(
            call,
            mutating,
            settled,
            parks.interactions(),
            context.data(),
        )
        .await
    }

    /// Record what a call came to, with the cards it showed and the data it emitted. `Err` is the
    /// reason the turn must stop after it.
    async fn settle_call(
        &mut self,
        call: &ToolCallBlock,
        mutating: bool,
        settled: Settlement,
        interactions: Vec<Interaction>,
        data: Vec<DataPart>,
    ) -> Result<(), InterruptReason> {
        self.record(ToolResultEntry {
            interactions,
            display: settled.display,
            images: settled.images,
            data,
            ..ToolResultEntry::new(call, mutating, settled.outcome, settled.output)
        })
        .await;
        match settled.stop {
            Some(reason) => Err(reason),
            None => self.after_result().await,
        }
    }

    /// What stands between a call's input and its run: the user's approval, where the call asks
    /// for one, and the durable record that a state-changing call is about to begin.
    async fn clear_to_run(
        &self,
        call: &ToolCallBlock,
        input: &Value,
        effect: ToolEffect,
        parks: &CallParks,
    ) -> Clearance {
        if self.tools.approval_for(&call.name, input) == Some(Approval::Required) {
            match self.approval(call, input, parks).await {
                Clearance::Run => {}
                other => return other,
            }
        }
        if effect == ToolEffect::Mutating
            && let Some(reason) = self.record_intent(call, parks).await
        {
            return Clearance::Stop(reason);
        }
        // A cancel that arrived while the call waited — for its approval, or carried in by the
        // lease writes above — stops it before it runs.
        match self.stop_reason() {
            Some(reason) => Clearance::Stop(reason),
            None => Clearance::Run,
        }
    }

    /// Park for the user's approval, and re-arm the lease once it is given.
    async fn approval(&self, call: &ToolCallBlock, input: &Value, parks: &CallParks) -> Clearance {
        let site = ParkSite {
            broker: &self.broker,
            journal: &*self.journal,
            frames: &self.frames,
            cancel: &self.cancel,
            parks,
            session_id: &self.session_id,
            tool_call_id: &call.call_id,
            name: &call.name,
        };
        match ask_approval(site, input.clone()).await {
            Ok(Verdict::Approved) => {}
            Ok(Verdict::Denied { reason }) => return Clearance::Denied { reason },
            Err(InteractionError::TurnEnded(reason)) => return Clearance::Stop(reason),
            Err(_) => return Clearance::Stop(InterruptReason::ClientGone),
        }
        // The approval may have arrived long after the lease lapsed: the tool must not run under a
        // successor's claim. Re-arming (not merely reading) the lease closes that window for the
        // whole execution.
        match self.journal.renew_lease().await.refusal() {
            Some(reason) => Clearance::Stop(reason),
            None => Clearance::Run,
        }
    }

    /// Record durably that a state-changing call is about to begin, its end unknown until its result
    /// says otherwise. `Some` is why it could not be, and the turn must stop.
    async fn record_intent(
        &self,
        call: &ToolCallBlock,
        parks: &CallParks,
    ) -> Option<InterruptReason> {
        let unseen = Settlement::unseen();
        let intent = ToolResultEntry {
            interactions: parks.interactions(),
            ..ToolResultEntry::new(call, true, unseen.outcome, unseen.output)
        };
        self.checkpoint(Some(Entry::ToolResult(intent))).await
    }

    /// Run the tool within its budget — time parked on the user excluded. A state-changing tool
    /// always runs to its end (a cancel or a disconnect never cuts a side effect in half); a
    /// read-only one is dropped the moment the turn must stop.
    async fn execute(
        &self,
        tool: &RegisteredTool,
        input: Value,
        context: &ToolContext,
        parks: &CallParks,
        mutating: bool,
    ) -> Execution {
        let budget = self.tools.max_tool_runtime;
        let started = Instant::now();
        let mut run = std::pin::pin!(
            std::panic::AssertUnwindSafe(async { tool.tool.call(input, context).await })
                .catch_unwind()
        );
        loop {
            let allowance = budget.saturating_add(parks.parked());
            let Some(remaining) = allowance.checked_sub(started.elapsed()) else {
                return Execution::TimedOut;
            };
            let wait = if parks.parking() {
                remaining.max(PARKED_POLL)
            } else {
                remaining
            };
            tokio::select! {
                output = &mut run => {
                    return match output {
                        Ok(output) => Execution::Done(output),
                        Err(_) => {
                            tracing::error!(session_id = %self.session_id, tool = %tool.name, "tool panicked");
                            Execution::Crashed
                        }
                    };
                }
                () = tokio::time::sleep(wait) => {}
                () = self.cancel.cancelled(), if !mutating => {
                    return Execution::Stopped(self.stop_reason().unwrap_or(InterruptReason::Cancelled));
                }
                () = self.frames.closed(), if !mutating => {
                    return Execution::Stopped(InterruptReason::ClientGone);
                }
            }
        }
    }

    /// Checkpoint after a result — the round's progress is durable before the next call.
    async fn after_result(&self) -> Result<(), InterruptReason> {
        match self.checkpoint(None).await {
            None => Ok(()),
            Some(reason) => Err(reason),
        }
    }

    /// Record one result: the transcript entry and its frame.
    async fn record(&mut self, result: ToolResultEntry) {
        let frame =
            ToolState::settled(&result).settling_frame(result.call_id.clone(), result.name.clone());
        self.tail.push(Entry::ToolResult(result));
        if let Some(frame) = frame {
            let _ = self.frames.send(frame).await;
        }
    }

    /// Record a call that never ran.
    pub(super) async fn record_not_executed(&mut self, call: &ToolCallBlock) {
        let result = self.not_executed(call);
        self.record(result).await;
    }

    /// Record a call stopped before it ran, after it may have asked the user.
    async fn record_stopped(&mut self, call: &ToolCallBlock, parks: &CallParks) {
        let result = ToolResultEntry {
            interactions: parks.interactions(),
            ..self.not_executed(call)
        };
        self.record(result).await;
    }

    /// The result of a call that never ran.
    pub(super) fn not_executed(&self, call: &ToolCallBlock) -> ToolResultEntry {
        let mutating = self
            .lookup(&call.name)
            .is_some_and(|tool| tool.effect == ToolEffect::Mutating);
        ToolResultEntry::new(
            call,
            mutating,
            ToolOutcome::NotExecuted,
            json!({ "error": NOT_EXECUTED }),
        )
    }

    /// The tools the model can call now, in a stable order: the core, then each loaded group's.
    pub(super) fn callable(&self) -> impl Iterator<Item = &RegisteredTool> {
        let loaded = self
            .tools
            .groups
            .iter()
            .filter(|group| self.active_groups.contains(&group.id));
        self.tools
            .tools
            .iter()
            .chain(loaded.flat_map(|group| &group.tools))
    }

    fn lookup(&self, name: &str) -> Option<&RegisteredTool> {
        self.callable().find(|tool| tool.name == name)
    }

    /// The error value for a call to a tool that is not callable: which group to load, or which
    /// tools exist.
    fn unavailable(&self, name: &str) -> Value {
        if let Some(group) = self
            .tools
            .groups
            .iter()
            .find(|group| group.tools.iter().any(|tool| tool.name == name))
        {
            return json!({
                "error": format!(
                    "'{name}' belongs to the '{}' tool group, which is not loaded yet. Call \
                     {LOAD_TOOL_GROUP} with group \"{}\" first, then call it.",
                    group.id, group.id
                ),
            });
        }
        let mut available: Vec<&str> = self.callable().map(|tool| tool.name.as_str()).collect();
        if !self.tools.groups.is_empty() {
            available.push(LOAD_TOOL_GROUP);
        }
        json!({
            "error": format!("'{name}' is not an available tool. Available tools: {}", available.join(", ")),
        })
    }

    /// The group loader: activate a group for the rest of the session.
    fn load_group(&mut self, input: &Value) -> (ToolOutcome, Value) {
        let Some(id) = input.get("group").and_then(Value::as_str) else {
            return (
                ToolOutcome::Failed,
                json!({ "error": "missing required string field 'group'" }),
            );
        };
        let Some(group) = self.tools.groups.iter().find(|group| group.id == id) else {
            let ids: Vec<&str> = self
                .tools
                .groups
                .iter()
                .map(|group| group.id.as_str())
                .collect();
            return (
                ToolOutcome::Failed,
                json!({ "error": format!("unknown tool group '{id}'; available: {}", ids.join(", ")) }),
            );
        };
        let tools: Vec<&str> = group.tools.iter().map(|tool| tool.name.as_str()).collect();
        let mut output = json!({ "loaded": id, "tools": tools });
        if !self.active_groups.contains(id) {
            output["note"] = json!("these tools are callable from your next step");
            if let Some(instructions) = &group.instructions {
                output["instructions"] = json!(instructions);
            }
            self.active_groups.insert(id.to_owned());
            self.tools_changed = true;
        } else {
            output["note"] = json!("this group is already loaded; its tools are available now");
        }
        (ToolOutcome::Succeeded, output)
    }
}
