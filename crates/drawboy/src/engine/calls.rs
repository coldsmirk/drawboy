//! A round's tool calls, run one at a time in call order under the audit invariants.
//!
//! Per call: resolve the tool (the group loader is the engine's own), prepare and validate the
//! arguments, park for approval when the tool requires it (and re-arm the lease once approved),
//! durably record the intent of a state-changing call, run it within its budget, and record the
//! result. Every call ends with exactly one result entry and one `tool_output_*` frame.

use std::time::{Duration, Instant};

use futures::FutureExt;

use serde_json::{Value, json};

use crate::engine::Turn;
use crate::frame::{Frame, InteractionKind};
use crate::interact::{CallParks, InteractionAnswer, InteractionError, ParkSite, Verdict, park};
use crate::tool::{LOAD_TOOL_GROUP, RegisteredTool, ToolContext, ToolEffect};
use crate::transcript::{Entry, InterruptReason, ToolCallBlock, ToolOutcome, ToolResultEntry};
use crate::ui_message::clip_summary;

/// What the model reads for a call that never ran.
const NOT_EXECUTED: &str = "the turn ended before this call ran; it was not executed";

/// What the model reads for a state-changing call whose end was never observed — the intent
/// record's verdict, and a timed-out call's.
const OUTCOME_UNKNOWN: &str = "the turn ended while this call was running; its effect may or may \
                               not have happened — verify the current state before retrying";

/// What the model reads for a denied approval the user said nothing with. The denial is final.
const DENIED: &str = "The user declined this operation on the confirmation card. Do not retry \
                      it; ask the user in chat if a different approach is needed.";

/// What the model reads for a denied approval the user answered in words (`user_said` beside it):
/// the call as asked is over, and the words say what comes next.
const DENIED_WITH_WORDS: &str = "The user declined this operation on the confirmation card and \
                                 said the words in `user_said` instead; it did not run. Treat \
                                 them as the user's latest message: if they ask for the operation \
                                 with a change, call the tool again with that change — a new card \
                                 asks them to confirm it; otherwise do what they say, and never \
                                 repeat the call unchanged.";

/// What the model reads for a read-only call that overran its budget.
const READ_TIMED_OUT: &str = "the tool did not finish within its time budget";

/// What the model reads for a read-only call that crashed.
const READ_CRASHED: &str = "the tool failed unexpectedly";

/// What the model reads for a state-changing call that crashed: its effect is unknown.
const MUTATION_CRASHED: &str = "the tool failed unexpectedly while running; its effect may or may \
                                not have happened — verify the current state before retrying";

/// Wakeup coarseness while a call is parked on the user: the allowance grows in lockstep with the
/// park, so the wait re-evaluates at least this far apart instead of chasing a moving edge.
const PARKED_POLL: Duration = Duration::from_secs(1);

/// How one execution ended.
enum Execution {
    Done(Value),
    /// The tool panicked (host code): the turn survives it.
    Crashed,
    TimedOut,
    Stopped(InterruptReason),
}

impl Execution {
    /// How the call settled: its outcome, what the model reads of it, and why the turn stops after
    /// it — where it does.
    fn settled(self, mutating: bool) -> (ToolOutcome, Value, Option<InterruptReason>) {
        match self {
            Self::Done(output) if output.get("error").is_some() => {
                (ToolOutcome::Failed, output, None)
            }
            Self::Done(output) => (ToolOutcome::Succeeded, output, None),
            // A crash ends the call, not the turn: the model reads what became of it.
            Self::Crashed if mutating => (
                ToolOutcome::Unknown,
                json!({ "error": MUTATION_CRASHED }),
                None,
            ),
            Self::Crashed => (ToolOutcome::Failed, json!({ "error": READ_CRASHED }), None),
            Self::TimedOut if mutating => (
                ToolOutcome::Unknown,
                json!({ "error": OUTCOME_UNKNOWN }),
                Some(InterruptReason::ToolTimeout),
            ),
            Self::TimedOut => (
                ToolOutcome::Failed,
                json!({ "error": READ_TIMED_OUT }),
                None,
            ),
            // Only a read-only call is ever stopped mid-run: it changed nothing.
            Self::Stopped(reason) => (
                ToolOutcome::NotExecuted,
                json!({ "error": NOT_EXECUTED }),
                Some(reason),
            ),
        }
    }
}

/// Whether a call whose arguments hold may run.
enum Clearance {
    Run,
    /// The user declined it, with what they said instead, if anything.
    Denied {
        words: Option<String>,
    },
    /// The turn must stop before it runs.
    Stop(InterruptReason),
}

/// The call's arguments as its tool takes them, or what the model reads of why they are refused:
/// the schema's verdict, then the tool's own on what a schema cannot judge — before the user is
/// asked to approve a call that would be refused anyway.
fn judged_arguments(tool: &RegisteredTool, call: &ToolCallBlock) -> Result<Value, Value> {
    let input = match &call.input {
        Value::Null => json!({}),
        input => input.clone(),
    };
    let input = tool
        .schema
        .check(&call.name, tool.tool.prepare_arguments(input))?;
    match tool.tool.check_arguments(&input) {
        Ok(()) => Ok(input),
        Err(refusal) => Err(json!({ "error": refusal })),
    }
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
        let mutating = tool.tool.effect() == ToolEffect::Mutating;
        let requires_approval = tool.requires_approval;
        let input = match judged_arguments(tool, call) {
            Ok(input) => input,
            Err(refusal) => {
                self.record(ToolResultEntry::new(
                    call,
                    mutating,
                    ToolOutcome::Failed,
                    refusal,
                ))
                .await;
                return self.after_result().await;
            }
        };

        let parks = CallParks::default();
        let cleared = self
            .clear_to_run(call, &input, mutating, requires_approval, &parks)
            .await;
        match cleared {
            Clearance::Run => {}
            Clearance::Denied { words } => {
                self.record_denied(call, mutating, &parks, words).await;
                return self.after_result().await;
            }
            // Nothing has happened yet.
            Clearance::Stop(reason) => {
                self.record_stopped(call, &parks).await;
                return Err(reason);
            }
        }

        let context = ToolContext::new(
            call.call_id.clone(),
            call.name.clone(),
            self.session_id.clone(),
            self.frames.clone(),
            self.broker.clone(),
            self.journal.clone(),
            self.cancel.clone(),
            parks.clone(),
        );
        let execution = {
            let tool = self.lookup(&call.name).expect("resolved above");
            self.execute(tool, input, &context, &parks, mutating).await
        };
        let (outcome, output, stop) = execution.settled(mutating);
        self.record(ToolResultEntry {
            asked: parks.asked(),
            data: context.take_data(),
            ..ToolResultEntry::new(call, mutating, outcome, output)
        })
        .await;
        match stop {
            Some(reason) => Err(reason),
            None => self.after_result().await,
        }
    }

    /// What stands between a call's arguments and its run: the user's approval, where the tool asks
    /// for one, and the durable record that a state-changing call is about to begin.
    async fn clear_to_run(
        &self,
        call: &ToolCallBlock,
        input: &Value,
        mutating: bool,
        requires_approval: bool,
        parks: &CallParks,
    ) -> Clearance {
        if requires_approval {
            match self.approval(call, input, parks).await {
                Clearance::Run => {}
                other => return other,
            }
        }
        if mutating && let Some(reason) = self.record_intent(call, parks).await {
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
        let answer = park(
            ParkSite {
                broker: &self.broker,
                journal: &*self.journal,
                frames: &self.frames,
                cancel: &self.cancel,
                parks,
                session_id: &self.session_id,
                tool_call_id: &call.call_id,
            },
            InteractionKind::Approval,
            &call.name,
            input.clone(),
        )
        .await;
        match answer {
            Ok(InteractionAnswer::Approval(Verdict::Approved)) => {}
            Ok(InteractionAnswer::Approval(Verdict::Denied { words })) => {
                return Clearance::Denied { words };
            }
            Ok(InteractionAnswer::Question { .. }) => {
                unreachable!("the broker delivers only answers of the parked kind")
            }
            Err(InteractionError::ClientGone) => {
                return Clearance::Stop(InterruptReason::ClientGone);
            }
            Err(InteractionError::TurnEnded(reason)) => return Clearance::Stop(reason),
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
        let intent = ToolResultEntry {
            asked: parks.asked(),
            ..ToolResultEntry::new(
                call,
                true,
                ToolOutcome::Unknown,
                json!({ "error": OUTCOME_UNKNOWN }),
            )
        };
        self.checkpoint(Some(Entry::ToolResult(intent))).await
    }

    /// Record a call the user declined, with what they said instead.
    async fn record_denied(
        &mut self,
        call: &ToolCallBlock,
        mutating: bool,
        parks: &CallParks,
        words: Option<String>,
    ) {
        let output = match &words {
            None => json!({ "error": DENIED }),
            Some(words) => json!({ "error": DENIED_WITH_WORDS, "user_said": words }),
        };
        self.record(ToolResultEntry {
            asked: parks.asked(),
            words,
            ..ToolResultEntry::new(call, mutating, ToolOutcome::Denied, output)
        })
        .await;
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
            std::panic::AssertUnwindSafe(tool.tool.call(input, context)).catch_unwind()
        );
        loop {
            let allowance = budget + parks.parked();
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
                            tracing::error!(session_id = %self.session_id, tool = tool.name(), "tool panicked");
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
        let summary = clip_summary(&result.output);
        let (id, name) = (result.call_id.clone(), result.name.clone());
        let frame = match result.outcome {
            ToolOutcome::Succeeded => Frame::ToolOutputAvailable { id, name, summary },
            ToolOutcome::Failed => Frame::ToolOutputError { id, name, summary },
            ToolOutcome::Denied => Frame::ToolOutputDenied {
                id,
                name,
                summary,
                words: result.words.clone(),
            },
            ToolOutcome::Unknown => Frame::ToolOutputUnknown { id, name, summary },
            ToolOutcome::NotExecuted => Frame::ToolOutputInterrupted { id, name, summary },
        };
        self.tail.push(Entry::ToolResult(result));
        let _ = self.frames.send(frame).await;
    }

    /// Record a call that never ran.
    pub(super) async fn record_not_executed(&mut self, call: &ToolCallBlock) {
        let result = self.not_executed(call);
        self.record(result).await;
    }

    /// Record a call stopped before it ran, after it may have asked the user.
    async fn record_stopped(&mut self, call: &ToolCallBlock, parks: &CallParks) {
        let result = ToolResultEntry {
            asked: parks.asked(),
            ..self.not_executed(call)
        };
        self.record(result).await;
    }

    /// The result of a call that never ran.
    pub(super) fn not_executed(&self, call: &ToolCallBlock) -> ToolResultEntry {
        let mutating = self
            .lookup(&call.name)
            .is_some_and(|tool| tool.tool.effect() == ToolEffect::Mutating);
        ToolResultEntry::new(
            call,
            mutating,
            ToolOutcome::NotExecuted,
            json!({ "error": NOT_EXECUTED }),
        )
    }

    /// A callable tool by name: the core, or a loaded group's.
    fn lookup(&self, name: &str) -> Option<&RegisteredTool> {
        self.tools
            .tools
            .iter()
            .chain(
                self.tools
                    .groups
                    .iter()
                    .filter(|group| self.active_groups.contains(&group.id))
                    .flat_map(|group| group.tools.iter()),
            )
            .find(|tool| tool.name() == name)
    }

    /// The error value for a call to a tool that is not callable: which group to load, or which
    /// tools exist.
    fn unavailable(&self, name: &str) -> Value {
        if let Some(group) = self
            .tools
            .groups
            .iter()
            .find(|group| group.tools.iter().any(|tool| tool.name() == name))
        {
            return json!({
                "error": format!(
                    "'{name}' belongs to the '{}' tool group, which is not loaded yet. Call \
                     {LOAD_TOOL_GROUP} with group \"{}\" first, then call it.",
                    group.id, group.id
                ),
            });
        }
        let mut available: Vec<&str> = self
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
            .map(RegisteredTool::name)
            .collect();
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
        let tools: Vec<&str> = group.tools.iter().map(RegisteredTool::name).collect();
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
