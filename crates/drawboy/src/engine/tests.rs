//! The engine's invariants, driven by scripted provider rounds (drawboy's own test transport) and
//! scripted journals: record-before-execute, every exit commits, retries only before output,
//! approvals, argument validation, deferred groups, folds — and parity: every run's frames,
//! reduced the way a client reduces them, equal what the run's committed entries derive.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::*;
use crate::interact::{
    Answer, AskQuestion, InteractionAnswer, Question, QuestionAnswer, Resolution, Verdict,
};
use crate::model::{ModelProfile, ModelSource};
use crate::provider::ProviderKind;
use crate::sink::CancelReason;
use crate::tool::{Tool, ToolContext, ToolEffect, ToolError, ToolOutput};
use crate::tool_set::{Approval, ToolGroup};
use crate::transcript::{
    AssistantContent, ProviderCall, ToolImage, ToolOutcome, ToolResultEntry, UserContent,
};
use crate::transport::scripted::{Script, Step};
use crate::transport::{Completion, RoundEvent, classify_response};
use crate::ui_message::{
    AssistantPart, NoticeCode, ToolPart, ToolState, UiMessage, UserPart, derive_ui_messages,
};

const SESSION: &str = "s1";

/// The provider of a test: rounds and summaries scripted per call (see [`Script`]). Stalls answer
/// the stream calls before every scripted round.
#[derive(Clone)]
struct Scripted {
    script: Script,
}

impl Scripted {
    fn rounds(rounds: Vec<Vec<Step>>) -> Self {
        Self {
            script: Script::rounds(rounds),
        }
    }

    fn summaries(self, summaries: Vec<Result<Completion, ProviderFailure>>) -> Self {
        Self {
            script: self.script.summaries(summaries),
        }
    }

    /// Answer the next stream call with `prefix` (if any), then silence.
    fn stall(self, prefix: Option<&str>) -> Self {
        let mut round: Vec<Step> = prefix.map(text).into_iter().collect();
        round.push(Step::Stall);
        Self {
            script: self.script.first(round),
        }
    }
}

fn usage(input: u64, output: u64) -> TokenUsage {
    TokenUsage {
        input,
        cache_read: 0,
        cache_write: 0,
        output,
        reasoning: 0,
    }
}

fn done(input: u64, output: u64) -> Step {
    RoundEvent::Finished {
        finish: None,
        usage: Some(usage(input, output)),
        origin: None,
    }
    .into()
}

fn done_with(finish: RoundFinish) -> Step {
    RoundEvent::Finished {
        finish: Some(finish),
        usage: Some(usage(100, 10)),
        origin: None,
    }
    .into()
}

fn provider_error(status: u16, body: &str) -> Step {
    RoundEvent::Failed(classify_response(Some(status), body, None)).into()
}

fn call(key: &str, name: &str, input: Value) -> Step {
    RoundEvent::ToolCall {
        key: key.into(),
        name: name.into(),
        input,
        provider: None,
    }
    .into()
}

/// A call the provider issued its own id for.
fn provider_call(key: &str, name: &str, input: Value, id: &str) -> Step {
    RoundEvent::ToolCall {
        key: key.into(),
        name: name.into(),
        input,
        provider: Some(ProviderCall {
            id: Some(id.into()),
            native: None,
        }),
    }
    .into()
}

fn call_name(key: &str, name: &str) -> Step {
    RoundEvent::ToolCallStart {
        key: key.into(),
        name: name.into(),
    }
    .into()
}

fn call_arguments(key: &str, delta: &str) -> Step {
    RoundEvent::ToolCallDelta {
        key: key.into(),
        delta: delta.into(),
    }
    .into()
}

fn text(text: &str) -> Step {
    RoundEvent::Text {
        key: "text".into(),
        text: text.into(),
    }
    .into()
}

fn reasoning(text: &str) -> Step {
    RoundEvent::ReasoningDelta {
        key: "reasoning".into(),
        text: text.into(),
    }
    .into()
}

/// The summarizer's memo.
fn memo(text: &str) -> Result<Completion, ProviderFailure> {
    Ok(Completion {
        text: text.into(),
        finish: None,
        usage: None,
    })
}

fn profile(window: u32) -> ModelProfile {
    ModelProfile {
        window,
        max_output: Some(8_192),
        supports_vision: false,
        vision_declared: false,
        reasoning: false,
        effort_levels: Vec::new(),
        thinking: None,
        accepts_temperature: None,
        tool_call: Some(true),
        pricing: None,
        source: ModelSource::Catalog,
    }
}

fn policy() -> TurnPolicy {
    TurnPolicy {
        retry: RetryPolicy {
            max_attempts: 3,
            base_delay: Duration::from_millis(5),
            max_delay: Duration::from_millis(20),
        },
        ..TurnPolicy::default()
    }
}

/// A journal that records every checkpoint and refuses on cue.
#[derive(Default)]
struct Journal {
    checkpoints: Mutex<Vec<Vec<Entry>>>,
    renewals: AtomicUsize,
    /// Refuse the checkpoint with this 1-based index.
    refuse_checkpoint: Option<(usize, JournalOutcome)>,
    refuse_renewal: Option<JournalOutcome>,
    /// A renewal carries in a cancel (the durable request another replica recorded), as the
    /// host's journal delivers one: the turn's cancel is set, and the write still lands.
    cancel_on_renewal: bool,
    /// The running turn's cancel (the harness hands it over).
    turn: Mutex<Option<TurnCancel>>,
    /// Every card record, in order.
    parks: Mutex<Vec<Option<Interaction>>>,
}

impl Journal {
    fn refusing_checkpoint(index: usize, outcome: JournalOutcome) -> Arc<Self> {
        Arc::new(Self {
            refuse_checkpoint: Some((index, outcome)),
            ..Self::default()
        })
    }
}

#[async_trait]
impl TurnJournal for Journal {
    async fn checkpoint(&self, entries: &[Entry]) -> JournalOutcome {
        let mut checkpoints = self.checkpoints.lock().unwrap();
        checkpoints.push(entries.to_vec());
        match self.refuse_checkpoint {
            Some((index, outcome)) if index == checkpoints.len() => outcome,
            _ => JournalOutcome::Recorded,
        }
    }

    async fn renew_lease(&self) -> JournalOutcome {
        self.renewals.fetch_add(1, Ordering::SeqCst);
        if self.cancel_on_renewal
            && let Some(turn) = self.turn.lock().unwrap().as_ref()
        {
            turn.cancel(CancelReason::Cancelled);
        }
        self.refuse_renewal.unwrap_or(JournalOutcome::Recorded)
    }

    async fn parked(&self, interaction: Option<&Interaction>) -> JournalOutcome {
        self.parks.lock().unwrap().push(interaction.cloned());
        JournalOutcome::Recorded
    }
}

/// A tool that counts its calls, emits one data part, and can take its time. With a journal it
/// also captures the newest checkpoint at the moment it ran (the record-before-execute probe).
struct Probe {
    name: &'static str,
    effect: ToolEffect,
    calls: Arc<AtomicUsize>,
    delay: Duration,
    journal: Option<Arc<Journal>>,
    seen: Arc<Mutex<Option<Vec<Entry>>>>,
}

impl Probe {
    fn new(name: &'static str, effect: ToolEffect) -> Self {
        Self {
            name,
            effect,
            calls: Arc::default(),
            delay: Duration::ZERO,
            journal: None,
            seen: Arc::default(),
        }
    }

    fn slow(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

#[async_trait]
impl Tool for Probe {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "A probe tool."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "title": { "type": "string" } },
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        self.effect
    }

    async fn call(&self, _input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(journal) = &self.journal {
            *self.seen.lock().unwrap() = journal.checkpoints.lock().unwrap().last().cloned();
        }
        context
            .emit_data("probe.ran", json!({ "tool": self.name }))
            .await;
        tokio::time::sleep(self.delay).await;
        Ok(json!({ "ok": true }).into())
    }
}

/// A tool whose host code panics.
struct Panicker(ToolEffect);

#[async_trait]
impl Tool for Panicker {
    fn name(&self) -> &str {
        "flaky"
    }

    fn description(&self) -> &str {
        "Crashes."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn effect(&self) -> ToolEffect {
        self.0
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        panic!("host bug")
    }
}

/// A tool that ends as it is told.
struct Ends {
    effect: ToolEffect,
    end: Result<ToolOutput, ToolError>,
}

#[async_trait]
impl Tool for Ends {
    fn name(&self) -> &str {
        "ends"
    }

    fn description(&self) -> &str {
        "Ends as it is told."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn effect(&self) -> ToolEffect {
        self.effect
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.end.clone()
    }
}

/// A read tool that asks the user before it answers.
struct Interviewer;

#[async_trait]
impl Tool for Interviewer {
    fn name(&self) -> &str {
        "interview"
    }

    fn description(&self) -> &str {
        "Asks the user."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn call(&self, _input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        match context
            .ask(vec![Question::new("system", "Which system?")])
            .await
        {
            Ok(answers) => Ok(json!({ "answers": answers }).into()),
            Err(error) => Err(error.to_string().into()),
        }
    }
}

/// A tool set whose changes run unasked.
fn unasked() -> ToolSet {
    ToolSet::new().approval(|_| Approval::NotRequired)
}

/// One turn's setup; [`Harness::run`] drives it like a host and a client together.
struct Harness {
    transport: Transport,
    tools: ToolSet,
    history: History,
    journal: Arc<Journal>,
    policy: TurnPolicy,
    /// Answers the interaction cards in order, as the answers would arrive over REST; the last
    /// one answers every card after it.
    answers: Vec<InteractionAnswer>,
    /// How long the user takes to answer.
    answer_delay: Duration,
    /// Cancels the turn at the first frame that matches.
    cancel_at: Option<fn(&Frame) -> bool>,
    /// The client leaves (stops reading) at the first frame that matches.
    leave_at: Option<fn(&Frame) -> bool>,
    /// The client leaves after this long, whatever it has seen.
    leave_after: Option<Duration>,
    /// The host's per-turn context document.
    context: Option<String>,
}

impl Harness {
    fn new(model: Scripted) -> Self {
        Self::on(ProviderKind::Deepseek, model, 200_000)
    }

    fn on(kind: ProviderKind, model: Scripted, window: u32) -> Self {
        Self {
            transport: Transport::scripted(kind, "test-model", profile(window), model.script),
            tools: ToolSet::new(),
            history: History::default(),
            journal: Arc::default(),
            policy: policy(),
            answers: Vec::new(),
            answer_delay: Duration::ZERO,
            cancel_at: None,
            leave_at: None,
            leave_after: None,
            context: None,
        }
    }

    fn tools(mut self, tools: ToolSet) -> Self {
        self.tools = tools;
        self
    }

    fn history(mut self, tail: Vec<Entry>) -> Self {
        self.history = History {
            fold: None,
            length: u32::try_from(tail.len()).unwrap(),
            tail,
            occupancy: None,
        };
        self
    }

    fn journal(mut self, journal: Arc<Journal>) -> Self {
        self.journal = journal;
        self
    }

    fn policy(mut self, policy: TurnPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Answers the next card.
    fn answer(mut self, answer: InteractionAnswer) -> Self {
        self.answers.push(answer);
        self
    }

    fn answer_after(mut self, delay: Duration) -> Self {
        self.answer_delay = delay;
        self
    }

    fn context(mut self, document: &str) -> Self {
        self.context = Some(document.to_owned());
        self
    }

    fn leave_after(mut self, after: Duration) -> Self {
        self.leave_after = Some(after);
        self
    }

    fn cancel_at(mut self, at: fn(&Frame) -> bool) -> Self {
        self.cancel_at = Some(at);
        self
    }

    fn leave_at(mut self, at: fn(&Frame) -> bool) -> Self {
        self.leave_at = Some(at);
        self
    }

    async fn run(self) -> Run {
        let (sender, mut receiver) = mpsc::channel(1024);
        let broker = Arc::new(InteractionBroker::new());
        let cancel = TurnCancel::new();
        let first_position = self.history.length;
        let request = TurnRequest {
            session_id: SESSION.into(),
            transport: self.transport,
            system: "You are a test assistant.".into(),
            context_document: self.context,
            history: self.history,
            user: UserEntry {
                message_id: "m1".into(),
                content: vec![UserContent::Text { text: "go".into() }],
            },
            tools: self.tools,
            active_groups: Vec::new(),
            policy: self.policy,
            directives: SummaryDirectives::default(),
        };
        *self.journal.turn.lock().unwrap() = Some(cancel.clone());
        let journal = self.journal.clone();
        let channels = TurnChannels {
            frames: FrameSink::new(sender, Duration::from_secs(5)),
            cancel: cancel.clone(),
            journal: self.journal,
            broker: broker.clone(),
        };
        let turn = tokio::spawn(run_turn(request, channels));
        let deadline = self
            .leave_after
            .map(|after| tokio::time::Instant::now() + after);
        let mut frames = Vec::new();
        let mut answers = Vec::new();
        let mut cards = 0;
        let mut left = false;
        loop {
            let frame = match deadline {
                Some(deadline) => tokio::select! {
                    frame = receiver.recv() => frame,
                    () = tokio::time::sleep_until(deadline) => {
                        left = true;
                        None
                    }
                },
                None => receiver.recv().await,
            };
            let Some(frame) = frame else { break };
            if let Frame::InteractionRequest { interaction, .. } = &frame {
                if let Some(answer) = self.answers.get(cards).or(self.answers.last()) {
                    let (broker, id, answer) =
                        (broker.clone(), interaction.id().to_owned(), answer.clone());
                    let delay = self.answer_delay;
                    answers.push(tokio::spawn(async move {
                        tokio::time::sleep(delay).await;
                        broker.resolve(SESSION, &id, answer)
                    }));
                }
                cards += 1;
            }
            if self.cancel_at.is_some_and(|at| at(&frame)) {
                cancel.cancel(CancelReason::Cancelled);
            }
            left = self.leave_at.is_some_and(|at| at(&frame));
            frames.push(frame);
            if left {
                break;
            }
        }
        drop(receiver);
        let outcome = turn.await.expect("a turn never panics");
        for answer in answers {
            assert_eq!(answer.await.unwrap(), Resolution::Delivered);
        }
        // What a process that died at any moment would have left behind is a whole transcript.
        for (index, checkpoint) in journal.checkpoints.lock().unwrap().iter().enumerate() {
            assert_whole(checkpoint, &format!("checkpoint {}", index + 1));
        }
        assert_whole(&outcome.entries, "the committed entries");
        // The host's terminal frame, once the outcome is committed.
        frames.push(Frame::Finish {
            reason: outcome.end.finish_reason(),
        });
        let run = Run {
            outcome,
            frames,
            first_position,
        };
        if !left {
            assert_eq!(
                client_view(&run.frames),
                run.derived(),
                "the live frames and the committed entries disagree"
            );
        }
        run
    }
}

struct Run {
    outcome: TurnOutcome,
    frames: Vec<Frame>,
    first_position: u32,
}

impl Run {
    fn kinds(&self) -> Vec<&'static str> {
        self.frames.iter().map(kind).collect()
    }

    fn results(&self) -> Vec<(&str, ToolOutcome)> {
        self.outcome
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::ToolResult(result) => Some((result.name.as_str(), result.outcome)),
                _ => None,
            })
            .collect()
    }

    fn result(&self, name: &str) -> &ToolResultEntry {
        self.outcome
            .entries
            .iter()
            .find_map(|entry| match entry {
                Entry::ToolResult(result) if result.name == name => Some(result),
                _ => None,
            })
            .expect("a result for the call")
    }

    fn end(&self) -> TurnEnd {
        self.outcome.end
    }

    /// The turn as its committed entries derive.
    fn derived(&self) -> Vec<UiMessage> {
        derive_ui_messages(
            &self.outcome.entries,
            self.first_position,
            &self.outcome.folds,
        )
    }

    /// The parts of the turn's last assistant message.
    fn parts(&self) -> Vec<AssistantPart> {
        match self.derived().pop() {
            Some(UiMessage::Assistant { parts }) => parts,
            other => panic!("expected an assistant message last, got {other:?}"),
        }
    }
}

fn kind(frame: &Frame) -> &'static str {
    match frame {
        Frame::TurnStart { .. } => "turn_start",
        Frame::StepStart => "step_start",
        Frame::StepEnd => "step_end",
        Frame::TextStart { .. } => "text_start",
        Frame::TextDelta { .. } => "text_delta",
        Frame::TextEnd { .. } => "text_end",
        Frame::ReasoningStart { .. } => "reasoning_start",
        Frame::ReasoningDelta { .. } => "reasoning_delta",
        Frame::ReasoningEnd { .. } => "reasoning_end",
        Frame::ToolInputStart { .. } => "tool_input_start",
        Frame::ToolInputDelta { .. } => "tool_input_delta",
        Frame::ToolInputAvailable { .. } => "tool_input_available",
        Frame::ToolOutputAvailable { .. } => "tool_output_available",
        Frame::ToolOutputError { .. } => "tool_output_error",
        Frame::ToolOutputDenied { .. } => "tool_output_denied",
        Frame::ToolOutputUnknown { .. } => "tool_output_unknown",
        Frame::ToolNotExecuted { .. } => "tool_not_executed",
        Frame::InteractionRequest { .. } => "interaction_request",
        Frame::InteractionResolved { .. } => "interaction_resolved",
        Frame::Data { .. } => "data",
        Frame::Usage { .. } => "usage",
        Frame::CompactionStart => "compaction_start",
        Frame::CompactionEnd { .. } => "compaction_end",
        Frame::Retry { .. } => "retry",
        Frame::Error { .. } => "error",
        Frame::Abort { .. } => "abort",
        Frame::Finish { .. } => "finish",
    }
}

/// A code as the notice of the same name.
fn notice(code: impl serde::Serialize) -> AssistantPart {
    AssistantPart::Notice {
        code: serde_json::from_value(serde_json::to_value(code).unwrap())
            .expect("every reason has a notice of its name"),
    }
}

/// The turn as a client rebuilds it from the frames alone, by the reducer's rules (PROTOCOL.md
/// §4) — the parity oracle.
fn client_view(frames: &[Frame]) -> Vec<UiMessage> {
    let mut view = ClientView {
        messages: vec![UiMessage::User {
            parts: vec![UserPart::Text { text: "go".into() }],
        }],
        ..ClientView::default()
    };
    for frame in frames {
        view.apply(frame);
    }
    view.flush();
    view.messages
}

/// A client's reducer state: every part addressed by its block or tool-call id.
#[derive(Default)]
struct ClientView {
    messages: Vec<UiMessage>,
    parts: Vec<(String, AssistantPart)>,
    /// Whether the turn showed any output (a step opened).
    shown: bool,
}

impl ClientView {
    fn part(&mut self, key: &str) -> &mut AssistantPart {
        &mut self
            .parts
            .iter_mut()
            .rev()
            .find(|(part_key, _)| part_key == key)
            .expect("a frame addresses an existing part")
            .1
    }

    fn push(&mut self, key: impl Into<String>, part: AssistantPart) {
        self.parts.push((key.into(), part));
    }

    fn flush(&mut self) {
        if !self.parts.is_empty() {
            let parts = self.parts.drain(..).map(|(_, part)| part).collect();
            self.messages.push(UiMessage::Assistant { parts });
        }
    }

    fn call(&mut self, tool_call_id: &str) -> &mut ToolPart {
        match self.part(tool_call_id) {
            AssistantPart::Tool(call) => call,
            other => panic!("expected a call, got {other:?}"),
        }
    }

    fn apply(&mut self, frame: &Frame) {
        match frame {
            Frame::StepStart => {
                self.shown = true;
                self.push("", AssistantPart::StepStart);
            }
            Frame::TextStart { id } => self.push(
                id,
                AssistantPart::Text {
                    text: String::new(),
                },
            ),
            Frame::ReasoningStart { id } => {
                self.push(
                    id,
                    AssistantPart::Reasoning {
                        text: String::new(),
                    },
                );
            }
            Frame::TextDelta { id, delta } | Frame::ReasoningDelta { id, delta } => {
                if let AssistantPart::Text { text } | AssistantPart::Reasoning { text } =
                    self.part(id)
                {
                    text.push_str(delta);
                }
            }
            Frame::ToolInputStart { tool_call_id, name } => self.push(
                tool_call_id,
                AssistantPart::Tool(ToolPart {
                    tool_call_id: tool_call_id.clone(),
                    name: name.clone(),
                    input: Value::Null,
                    interactions: vec![],
                    state: ToolState::InputStreaming,
                }),
            ),
            Frame::ToolInputAvailable {
                tool_call_id,
                name,
                input,
            } => {
                let complete = AssistantPart::Tool(ToolPart {
                    tool_call_id: tool_call_id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                    interactions: vec![],
                    state: ToolState::InputAvailable,
                });
                match self.parts.iter_mut().find(|(key, _)| key == tool_call_id) {
                    Some((_, part)) => *part = complete,
                    None => self.push(tool_call_id, complete),
                }
            }
            Frame::InteractionRequest {
                tool_call_id,
                interaction,
                ..
            } => {
                let call = self.call(tool_call_id);
                if let Interaction::Approval { input, .. } = interaction {
                    call.input = input.clone();
                    call.state = ToolState::ApprovalRequested;
                }
                call.interactions.push(interaction.clone());
            }
            Frame::InteractionResolved {
                tool_call_id,
                interaction_id,
                answer,
            } => {
                let call = self.call(tool_call_id);
                for card in &mut call.interactions {
                    if card.id() == interaction_id {
                        *card = card.clone().with_answer(answer.clone());
                    }
                }
                if call.state == ToolState::ApprovalRequested {
                    call.state = ToolState::ApprovalResponded;
                }
            }
            Frame::ToolOutputAvailable {
                tool_call_id,
                output,
                clipped,
                images,
                ..
            } => {
                self.call(tool_call_id).state = ToolState::OutputAvailable {
                    output: output.clone(),
                    clipped: *clipped,
                    images: images.clone(),
                };
            }
            Frame::ToolOutputError {
                tool_call_id,
                error,
                clipped,
                ..
            } => {
                self.call(tool_call_id).state = ToolState::OutputError {
                    error: error.clone(),
                    clipped: *clipped,
                };
            }
            Frame::ToolOutputUnknown {
                tool_call_id,
                error,
                clipped,
                ..
            } => {
                self.call(tool_call_id).state = ToolState::OutputUnknown {
                    error: error.clone(),
                    clipped: *clipped,
                };
            }
            Frame::ToolOutputDenied { tool_call_id, .. } => {
                self.call(tool_call_id).state = ToolState::OutputDenied;
            }
            Frame::ToolNotExecuted { tool_call_id, .. } => {
                self.call(tool_call_id).state = ToolState::NotExecuted;
            }
            Frame::Data {
                tool_call_id,
                data_type,
                payload,
            } => {
                // After the call's tool part and its earlier data parts.
                let data_key = format!("{tool_call_id}#data");
                let at = self
                    .parts
                    .iter()
                    .rposition(|(key, _)| *key == *tool_call_id || *key == data_key)
                    .expect("data follows its call");
                self.parts.insert(
                    at + 1,
                    (
                        data_key,
                        AssistantPart::Data {
                            tool_call_id: tool_call_id.clone(),
                            data_type: data_type.clone(),
                            payload: payload.clone(),
                        },
                    ),
                );
            }
            Frame::CompactionEnd {
                mode,
                failed: false,
                memo,
            } => {
                let seam = UiMessage::Compaction {
                    mode: *mode,
                    memo: memo.clone(),
                };
                if self.shown {
                    self.flush();
                    self.messages.push(seam);
                } else {
                    // Nothing shown yet: the fold covers what preceded the turn's message.
                    let at = self
                        .messages
                        .iter()
                        .rposition(|message| matches!(message, UiMessage::User { .. }))
                        .expect("the turn's user message");
                    self.messages.insert(at, seam);
                }
            }
            Frame::Abort { reason } => self.push("", notice(reason)),
            Frame::Error { code, message } => self.push(
                "",
                AssistantPart::Error {
                    code: *code,
                    message: message.clone(),
                },
            ),
            Frame::Finish { reason } => {
                if matches!(
                    reason,
                    FinishReason::Length | FinishReason::ContentFilter | FinishReason::MaxRounds
                ) {
                    self.push("", notice(reason));
                }
            }
            _ => {}
        }
    }
}

fn filler(exchanges: usize, bytes: usize) -> Vec<Entry> {
    (0..exchanges)
        .flat_map(|index| {
            [
                Entry::User(UserEntry {
                    message_id: format!("h{index}"),
                    content: vec![UserContent::Text {
                        text: "x".repeat(bytes),
                    }],
                }),
                Entry::Assistant(AssistantEntry {
                    origin: Origin {
                        provider: "deepseek".into(),
                        model: "test-model".into(),
                        wire: None,
                    },
                    content: vec![AssistantContent::text("y".repeat(bytes))],
                    end: RoundEnd::Stop,
                    usage: None,
                }),
            ]
        })
        .collect()
}

/// Every call in `entries` has exactly one result, and every result answers a call before it.
fn assert_whole(entries: &[Entry], what: &str) {
    let mut open: Vec<&str> = Vec::new();
    let mut answered: Vec<&str> = Vec::new();
    for entry in entries {
        match entry {
            Entry::Assistant(round) => {
                open.extend(round.tool_calls().map(|call| call.call_id.as_str()))
            }
            Entry::ToolResult(result) => {
                let call = result.call_id.as_str();
                assert!(
                    open.contains(&call),
                    "{what}: a result for no call ({call})"
                );
                assert!(!answered.contains(&call), "{what}: two results for {call}");
                answered.push(call);
            }
            Entry::User(_) => {}
        }
    }
    for call in open {
        assert!(answered.contains(&call), "{what}: {call} has no result");
    }
}

/// The outcomes a checkpoint records, by tool name, in order.
fn outcomes(entries: &[Entry]) -> Vec<(&str, ToolOutcome)> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::ToolResult(result) => Some((result.name.as_str(), result.outcome)),
            _ => None,
        })
        .collect()
}

fn is_text_delta(frame: &Frame) -> bool {
    matches!(frame, Frame::TextDelta { .. })
}

fn is_card(frame: &Frame) -> bool {
    matches!(frame, Frame::InteractionRequest { .. })
}

#[tokio::test]
async fn a_plain_reply_streams_blocks_inside_one_step() {
    let run = Harness::new(Scripted::rounds(vec![vec![
        reasoning("think"),
        text("Hello"),
        text(", world"),
        done(100, 10),
    ]]))
    .run()
    .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(
        run.kinds(),
        [
            "step_start",
            "reasoning_start",
            "reasoning_delta",
            "reasoning_end",
            "text_start",
            "text_delta",
            "text_delta",
            "text_end",
            "step_end",
            "usage",
            "finish",
        ]
    );
    assert_eq!(
        run.parts(),
        [
            AssistantPart::StepStart,
            AssistantPart::Reasoning {
                text: "think".into()
            },
            AssistantPart::Text {
                text: "Hello, world".into()
            },
        ]
    );
    assert_eq!(run.outcome.usage.len(), 1);
    assert_eq!(
        run.outcome.occupancy,
        Occupancy {
            tokens: 110,
            source: UsageSource::Reported
        }
    );
}

#[tokio::test]
async fn a_tool_round_runs_the_call_and_records_its_result_and_data() {
    let tool = Probe::new("list_notes", ToolEffect::ReadOnly);
    let calls = tool.calls.clone();
    let model = Scripted::rounds(vec![
        vec![
            provider_call("k1", "list_notes", json!({}), "call_p1"),
            done(100, 5),
        ],
        vec![text("No notes."), done(150, 5)],
    ]);
    let run = Harness::new(model).tools(unasked().tool(tool)).run().await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(
        run.kinds(),
        [
            "step_start",
            "tool_input_available",
            "data",
            "tool_output_available",
            "step_end",
            "step_start",
            "text_start",
            "text_delta",
            "text_end",
            "step_end",
            "usage",
            "finish",
        ]
    );
    assert_eq!(run.results(), [("list_notes", ToolOutcome::Succeeded)]);
    // The call runs under drawboy's own id and keeps the provider's for a same-model replay.
    let Entry::Assistant(round) = &run.outcome.entries[1] else {
        panic!("the round follows the user entry")
    };
    let recorded = round.tool_calls().next().unwrap();
    assert!(recorded.call_id.starts_with("call_"));
    assert_eq!(
        recorded
            .provider
            .as_ref()
            .and_then(|provider| provider.id.as_deref()),
        Some("call_p1")
    );
}

#[tokio::test]
async fn a_cancel_the_approval_renewal_carries_in_stops_the_call_before_it_runs() {
    let journal = Arc::new(Journal {
        cancel_on_renewal: true,
        ..Journal::default()
    });
    let probe = Probe::new("save", ToolEffect::Mutating);
    let calls = probe.calls.clone();
    let model = Scripted::rounds(vec![vec![call("c1", "save", json!({})), done(10, 5)]]);
    let run = Harness::new(model)
        .tools(ToolSet::new().tool(probe))
        .journal(journal)
        .answer(InteractionAnswer::Approval(Verdict::Approved))
        .run()
        .await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the approved call never ran"
    );
    assert_eq!(run.results(), [("save", ToolOutcome::NotExecuted)]);
    assert_eq!(run.end(), TurnEnd::Interrupted(InterruptReason::Cancelled));
}

#[tokio::test]
async fn the_user_message_is_recorded_before_the_first_request() {
    let journal = Arc::new(Journal::default());
    let model = Scripted::rounds(vec![vec![text("hi"), done(10, 1)]]);
    Harness::new(model).journal(journal.clone()).run().await;
    assert!(matches!(
        journal.checkpoints.lock().unwrap()[0].as_slice(),
        [Entry::User(_)]
    ));

    // And a turn whose message cannot be recorded never reaches the provider.
    let model = Scripted::rounds(vec![vec![text("hi"), done(10, 1)]]);
    let requests = model.script.clone();
    let run = Harness::new(model)
        .journal(Journal::refusing_checkpoint(1, JournalOutcome::Unavailable))
        .run()
        .await;
    assert_eq!(
        run.end(),
        TurnEnd::Interrupted(InterruptReason::AuditUnavailable)
    );
    assert_eq!(requests.round_requests().len(), 0);
}

#[tokio::test]
async fn a_mutating_call_is_recorded_before_it_runs() {
    let journal = Arc::new(Journal::default());
    let mut tool = Probe::new("save_note", ToolEffect::Mutating);
    tool.journal = Some(journal.clone());
    let seen = tool.seen.clone();
    let model = Scripted::rounds(vec![
        vec![
            call("k1", "save_note", json!({ "title": "milk" })),
            done(100, 5),
        ],
        vec![text("Saved."), done(120, 5)],
    ]);
    let run = Harness::new(model)
        .tools(unasked().tool(tool))
        .journal(journal)
        .run()
        .await;
    // When the tool ran, the newest checkpoint already held the call with the result-unknown
    // outcome.
    let intent = seen
        .lock()
        .unwrap()
        .clone()
        .expect("a checkpoint preceded the call");
    assert!(matches!(
        intent.last(),
        Some(Entry::ToolResult(result)) if result.outcome == ToolOutcome::Unknown && result.mutating
    ));
    // The committed entries carry the real result instead.
    assert_eq!(run.results(), [("save_note", ToolOutcome::Succeeded)]);
}

#[tokio::test]
async fn an_unrecordable_intent_stops_the_turn_before_the_side_effect() {
    let tool = Probe::new("save_note", ToolEffect::Mutating);
    let calls = tool.calls.clone();
    let model = Scripted::rounds(vec![vec![call("k1", "save_note", json!({})), done(100, 5)]]);
    let run = Harness::new(model)
        .tools(unasked().tool(tool))
        // 1: the user message; 2: the intent.
        .journal(Journal::refusing_checkpoint(2, JournalOutcome::Unavailable))
        .run()
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "the tool never ran");
    assert_eq!(
        run.end(),
        TurnEnd::Interrupted(InterruptReason::AuditUnavailable)
    );
    assert_eq!(run.results(), [("save_note", ToolOutcome::NotExecuted)]);
    assert_eq!(
        run.parts().last(),
        Some(&AssistantPart::Notice {
            code: NoticeCode::AuditUnavailable
        })
    );
}

#[tokio::test]
async fn every_checkpoint_of_a_multi_call_round_answers_every_call() {
    let journal = Arc::new(Journal::default());
    let model = Scripted::rounds(vec![
        vec![
            call("k1", "save_a", json!({})),
            call("k2", "save_b", json!({})),
            done(100, 5),
        ],
        vec![text("Saved both."), done(120, 5)],
    ]);
    let run = Harness::new(model)
        .tools(
            unasked()
                .tool(Probe::new("save_a", ToolEffect::Mutating))
                .tool(Probe::new("save_b", ToolEffect::Mutating)),
        )
        .journal(journal.clone())
        .run()
        .await;
    assert_eq!(
        run.results(),
        [
            ("save_a", ToolOutcome::Succeeded),
            ("save_b", ToolOutcome::Succeeded)
        ]
    );
    // What each moment of the round left durable: the call running is result-unknown, the ones
    // not reached yet never ran — until a later checkpoint says what happened.
    let checkpoints = journal.checkpoints.lock().unwrap();
    let rounds: Vec<Vec<(&str, ToolOutcome)>> = checkpoints
        .iter()
        .map(|checkpoint| outcomes(checkpoint))
        .collect();
    assert_eq!(
        rounds,
        [
            vec![],
            vec![
                ("save_a", ToolOutcome::Unknown),
                ("save_b", ToolOutcome::NotExecuted)
            ],
            vec![
                ("save_a", ToolOutcome::Succeeded),
                ("save_b", ToolOutcome::NotExecuted)
            ],
            vec![
                ("save_a", ToolOutcome::Succeeded),
                ("save_b", ToolOutcome::Unknown)
            ],
            vec![
                ("save_a", ToolOutcome::Succeeded),
                ("save_b", ToolOutcome::Succeeded)
            ],
        ]
    );
    // A process that died mid-round leaves a transcript the next request replays as-is: every
    // call the provider sees is answered.
    let survived = &checkpoints[1];
    let messages = replay(&ReplayInput {
        system: "",
        fold: None,
        tail: survived,
        turn_start: survived.len(),
        native_from: survived.len(),
        context_document: None,
        target: ReplayTarget {
            provider: "deepseek",
            model: "test-model",
            vision: false,
        },
        max_tool_output_bytes: 1_000,
    });
    let results = messages
        .iter()
        .filter_map(|message| match message {
            Message::User { content } => Some(content.iter()),
            _ => None,
        })
        .flatten()
        .filter(|part| matches!(part, rig::message::UserContent::ToolResult(_)))
        .count();
    assert_eq!(results, 2);
}

/// A state-changing tool that emits `data` frames — enough to fill a small frame buffer.
struct Chatty {
    name: &'static str,
    frames: usize,
    ran: Arc<Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl Tool for Chatty {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Reports progress."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, _input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.ran.lock().unwrap().push(self.name);
        for step in 0..self.frames {
            context.emit_data("progress", json!({ "step": step })).await;
        }
        Ok(json!({ "ok": true }).into())
    }
}

#[tokio::test]
async fn a_client_that_stops_reading_mid_round_gets_no_further_call() {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let tools = unasked()
        .tool(Chatty {
            name: "first",
            frames: 8,
            ran: ran.clone(),
        })
        .tool(Chatty {
            name: "second",
            frames: 0,
            ran: ran.clone(),
        });
    let model = Scripted::rounds(vec![vec![
        call("k1", "first", json!({})),
        call("k2", "second", json!({})),
        done(100, 5),
    ]]);
    // A reader that keeps its end open but stops reading once both calls are announced.
    let (sender, mut receiver) = mpsc::channel(4);
    let journal = Arc::new(Journal::default());
    let turn = tokio::spawn(run_turn(
        TurnRequest {
            session_id: SESSION.into(),
            transport: Transport::scripted(
                ProviderKind::Deepseek,
                "test-model",
                profile(200_000),
                model.script,
            ),
            system: String::new(),
            context_document: None,
            history: History::default(),
            user: UserEntry {
                message_id: "m1".into(),
                content: vec![UserContent::Text { text: "go".into() }],
            },
            tools,
            active_groups: Vec::new(),
            policy: policy(),
            directives: SummaryDirectives::default(),
        },
        TurnChannels {
            frames: FrameSink::new(sender, Duration::from_millis(10)),
            cancel: TurnCancel::new(),
            journal: journal.clone(),
            broker: Arc::new(InteractionBroker::new()),
        },
    ));
    let mut announced = 0;
    while announced < 2 {
        if let Some(Frame::ToolInputAvailable { .. }) = receiver.recv().await {
            announced += 1;
        }
    }
    let outcome = turn.await.expect("a turn never panics");
    drop(receiver);
    // The call that was running when the reader stalled settles; the next one never starts.
    assert_eq!(*ran.lock().unwrap(), ["first"]);
    assert_eq!(
        outcome.end,
        TurnEnd::Interrupted(InterruptReason::ClientGone)
    );
    assert_eq!(
        outcomes(&outcome.entries),
        [
            ("first", ToolOutcome::Succeeded),
            ("second", ToolOutcome::NotExecuted)
        ]
    );
}

#[tokio::test]
async fn a_superseded_checkpoint_stops_the_turn() {
    let model = Scripted::rounds(vec![
        vec![call("k1", "list_notes", json!({})), done(100, 5)],
        vec![text("never"), done(100, 5)],
    ]);
    let requests = model.script.clone();
    let run = Harness::new(model)
        .tools(ToolSet::new().tool(Probe::new("list_notes", ToolEffect::ReadOnly)))
        // 1: the user message; 2: after the result.
        .journal(Journal::refusing_checkpoint(2, JournalOutcome::Superseded))
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Interrupted(InterruptReason::Superseded));
    assert_eq!(
        requests.round_requests().len(),
        1,
        "no round after the lease was lost"
    );
    assert!(run.frames.contains(&Frame::Abort {
        reason: AbortReason::Superseded
    }));
}

#[tokio::test]
async fn an_approved_call_renews_the_lease_and_runs_and_a_denied_one_never_runs() {
    for (verdict, outcome) in [
        (Verdict::Approved, ToolOutcome::Succeeded),
        (Verdict::Denied { reason: None }, ToolOutcome::Denied),
    ] {
        let approved = verdict == Verdict::Approved;
        let journal = Arc::new(Journal::default());
        let tool = Probe::new("save_note", ToolEffect::Mutating);
        let calls = tool.calls.clone();
        let model = Scripted::rounds(vec![
            vec![call("k1", "save_note", json!({})), done(100, 5)],
            vec![text("ok"), done(120, 5)],
        ]);
        let run = Harness::new(model)
            .tools(ToolSet::new().tool(tool))
            .journal(journal.clone())
            .answer(InteractionAnswer::Approval(verdict.clone()))
            .run()
            .await;
        assert_eq!(calls.load(Ordering::SeqCst), usize::from(approved));
        assert_eq!(
            journal.renewals.load(Ordering::SeqCst),
            usize::from(approved)
        );
        assert_eq!(run.results(), [("save_note", outcome)]);
        let (tool_call_id, card) = run
            .frames
            .iter()
            .find_map(|frame| match frame {
                Frame::InteractionRequest {
                    tool_call_id,
                    interaction,
                    ..
                } => Some((tool_call_id.clone(), interaction.clone())),
                _ => None,
            })
            .expect("an approval card");
        let answered = card
            .clone()
            .with_answer(InteractionAnswer::Approval(verdict.clone()));
        assert!(matches!(card, Interaction::Approval { answer: None, .. }));
        let result = run.result("save_note");
        assert_eq!(tool_call_id, result.call_id);
        assert_eq!(result.interactions, std::slice::from_ref(&answered));
        // So does the intent a crash mid-run would leave standing.
        let intended = journal.checkpoints.lock().unwrap().iter().any(|entries| {
            matches!(entries.last(), Some(Entry::ToolResult(result))
                if result.outcome == ToolOutcome::Unknown
                    && result.interactions == std::slice::from_ref(&answered))
        });
        assert_eq!(intended, approved);
        assert!(run.kinds().contains(&"interaction_resolved"));
        // The card was journaled whole while it waited, and cleared once answered.
        assert_eq!(*journal.parks.lock().unwrap(), [Some(card), None]);
    }
}

#[tokio::test]
async fn a_denial_with_a_reason_is_read_in_the_same_turn_and_the_call_asked_anew() {
    let journal = Arc::new(Journal::default());
    let tool = Probe::new("save_note", ToolEffect::Mutating);
    let calls = tool.calls.clone();
    let model = Scripted::rounds(vec![
        vec![
            call("k1", "save_note", json!({ "title": "milk" })),
            done(100, 5),
        ],
        vec![
            call("k2", "save_note", json!({ "title": "牛奶" })),
            done(120, 5),
        ],
        vec![text("saved"), done(140, 5)],
    ]);
    let requests = model.script.clone();
    let run = Harness::new(model)
        .tools(ToolSet::new().tool(tool))
        .journal(journal.clone())
        .answer(InteractionAnswer::Approval(Verdict::Denied {
            reason: Some("标题用中文".into()),
        }))
        .answer(InteractionAnswer::Approval(Verdict::Approved))
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "only the approved call ran"
    );
    assert_eq!(
        run.results(),
        [
            ("save_note", ToolOutcome::Denied),
            ("save_note", ToolOutcome::Succeeded)
        ]
    );
    let denied = run.result("save_note");
    assert_eq!(denied.denial_reason(), Some("标题用中文"));
    assert_eq!(denied.output["reason"], "标题用中文");
    // Recorded before anything followed it: a checkpoint holds the denial and no later round.
    assert!(
        journal
            .checkpoints
            .lock()
            .unwrap()
            .iter()
            .any(|checkpoint| matches!(
                checkpoint.last(),
                Some(Entry::ToolResult(result)) if result.outcome == ToolOutcome::Denied
            ))
    );
    // The next round read them.
    let next = serde_json::to_string(&requests.round_requests()[1].messages).unwrap();
    assert!(next.contains("标题用中文"), "{next}");
}

/// A turn whose one call goes to `tool`, named `name`.
async fn one_call(name: &str, tool: impl Tool + 'static) -> Run {
    let model = Scripted::rounds(vec![
        vec![call("k1", name, json!({})), done(100, 5)],
        vec![text("ok"), done(120, 5)],
    ]);
    Harness::new(model).tools(unasked().tool(tool)).run().await
}

const MAY_HAVE_HAPPENED: &str =
    "unknown: it may have taken effect; verify the current state before calling again";

#[tokio::test]
async fn a_call_is_recorded_and_read_as_its_tool_ends_it() {
    use ToolEffect::{Mutating, ReadOnly};
    let value = json!({ "error": "a member like any other", "rows": 2 });
    let error = json!({ "code": "locked", "message": "it is locked" });
    let unknown = || ToolError::unknown("it timed out");
    for (effect, end, outcome, read) in [
        (
            Mutating,
            Ok(value.clone().into()),
            ToolOutcome::Succeeded,
            value.clone(),
        ),
        (
            ReadOnly,
            Ok(json!("plain text").into()),
            ToolOutcome::Succeeded,
            json!("plain text"),
        ),
        (
            Mutating,
            Err(error.clone().into()),
            ToolOutcome::Failed,
            json!({ "error": error }),
        ),
        (
            Mutating,
            Err(unknown()),
            ToolOutcome::Unknown,
            json!({ "error": "it timed out", "outcome": MAY_HAVE_HAPPENED }),
        ),
        // A read changed nothing, whatever it says.
        (
            ReadOnly,
            Err(unknown()),
            ToolOutcome::Failed,
            json!({ "error": "it timed out" }),
        ),
    ] {
        let run = one_call("ends", Ends { effect, end }).await;
        let result = run.result("ends");
        assert_eq!((result.outcome, &result.output), (outcome, &read));
        assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    }
}

/// A change that would run for a minute, and ends early and cleanly once its turn must stop.
struct Stoppable;

#[async_trait]
impl Tool for Stoppable {
    fn name(&self) -> &str {
        "export"
    }

    fn description(&self) -> &str {
        "Exports in batches."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, _input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        assert!(!context.is_cancelled());
        context
            .emit_data("export.batch", json!({ "done": 1 }))
            .await;
        tokio::select! {
            () = context.cancelled() => {}
            () = tokio::time::sleep(Duration::from_secs(60)) => {}
        }
        assert!(context.is_cancelled());
        Ok(json!({ "batches": 1 }).into())
    }
}

#[tokio::test]
async fn a_change_learns_that_its_turn_must_stop_whatever_the_cause() {
    let turn = || {
        let model = Scripted::rounds(vec![vec![call("k1", "export", json!({})), done(100, 5)]]);
        Harness::new(model).tools(unasked().tool(Stoppable))
    };
    let batch = |frame: &Frame| matches!(frame, Frame::Data { .. });
    let started = tokio::time::Instant::now();
    for (run, reason) in [
        (
            turn().cancel_at(batch).run().await,
            InterruptReason::Cancelled,
        ),
        (
            turn().leave_at(batch).run().await,
            InterruptReason::ClientGone,
        ),
    ] {
        assert_eq!(run.end(), TurnEnd::Interrupted(reason));
        assert_eq!(run.results(), [("export", ToolOutcome::Succeeded)]);
    }
    assert!(started.elapsed() < Duration::from_secs(30));
}

/// A tool whose host code panics over its input.
struct Fussy;

#[async_trait]
impl Tool for Fussy {
    fn name(&self) -> &str {
        "fussy"
    }

    fn description(&self) -> &str {
        "Never gets to run."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    fn check_input(&self, _input: &Value) -> Result<(), ToolError> {
        panic!("host bug")
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        unreachable!("its input is never accepted")
    }
}

#[tokio::test]
async fn nothing_a_host_gives_a_turn_brings_it_down() {
    let run = one_call("fussy", Fussy).await;
    assert_eq!(run.results(), [("fussy", ToolOutcome::Failed)]);
    assert!(!run.kinds().contains(&"interaction_request"));

    // No bound at all, and a tool twice: the one that joined runs.
    let model = Scripted::rounds(vec![
        vec![call("k1", "read", json!({})), done(100, 5)],
        vec![text("ok"), done(120, 5)],
    ]);
    let read = || Probe::new("read", ToolEffect::ReadOnly);
    let run = Harness::new(model)
        .tools(
            ToolSet::new()
                .tool(read())
                .tool(read())
                .max_tool_runtime(Duration::MAX),
        )
        .run()
        .await;
    assert_eq!(run.results(), [("read", ToolOutcome::Succeeded)]);
}

#[tokio::test]
async fn the_policy_judges_the_input_that_would_run_and_a_loaded_group_too() {
    let tool = Probe::new("save_note", ToolEffect::Mutating);
    let model = Scripted::rounds(vec![
        vec![
            call("k1", LOAD_TOOL_GROUP, json!({ "group": "notes" })),
            done(100, 5),
        ],
        vec![
            call("k2", "save_note", json!({ "title": "draft" })),
            call("k3", "save_note", json!({ "title": "final" })),
            done(100, 5),
        ],
        vec![text("ok"), done(120, 5)],
    ]);
    let run = Harness::new(model)
        .tools(
            ToolSet::new()
                .group(ToolGroup::new("notes", "Notes.").tool(tool))
                .approval(|call| {
                    assert_ne!(call.name(), LOAD_TOOL_GROUP, "the loader never asks");
                    match call.input()["title"].as_str() {
                        Some("draft") => Approval::NotRequired,
                        _ => Approval::by_effect(call),
                    }
                }),
        )
        .answer(InteractionAnswer::Approval(Verdict::Approved))
        .run()
        .await;
    let asked: Vec<usize> = run
        .outcome
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::ToolResult(result) => Some(result.interactions.len()),
            _ => None,
        })
        .collect();
    assert_eq!(asked, [0, 0, 1]);
}

/// The harness holds the stream and the record to one view; this one holds the view to the tool.
#[tokio::test]
async fn a_view_is_given_the_display_and_the_model_never_reads_it() {
    let long = json!({ "text": "x".repeat(100_000) });
    let shown = |end| async move {
        let run = one_call(
            "ends",
            Ends {
                effect: ToolEffect::Mutating,
                end,
            },
        )
        .await;
        let read = run.result("ends").output.to_string();
        let state = run.parts().into_iter().find_map(|part| match part {
            AssistantPart::Tool(call) => Some(call.state),
            _ => None,
        });
        (state.expect("the call"), read)
    };
    let whole = |output| ToolState::OutputAvailable {
        output,
        clipped: false,
        images: vec![],
    };
    for display in [json!({ "count": 3 }), Value::Null] {
        let output = ToolOutput::new(json!({ "rows": [1, 2, 3] })).with_display(display.clone());
        let (state, read) = shown(Ok(output)).await;
        assert_eq!(state, whole(display.clone()));
        assert_eq!(read, r#"{"rows":[1,2,3]}"#);

        let error = ToolError::unknown("it timed out").with_display(display.clone());
        let (state, read) = shown(Err(error)).await;
        assert_eq!(
            state,
            ToolState::OutputUnknown {
                error: Some(display),
                clipped: false
            }
        );
        assert!(read.contains("it timed out"));
    }
    let (state, read) = shown(Ok(long.clone().into())).await;
    assert!(matches!(
        state,
        ToolState::OutputAvailable { clipped: true, .. }
    ));
    assert_eq!(read, long.to_string(), "the record keeps the whole");
}

/// The record keeps what a tool drew and the view shows it, though a display stands in the place of
/// the value; a model without image input reads that it cannot see it.
#[tokio::test]
async fn an_image_of_a_tool_is_recorded_shown_and_told() {
    let image = ToolImage::new(b"\x89PNG\r\n\x1a\n").unwrap();
    let output = ToolOutput::new(json!({ "pages": 2 }))
        .with_image(image.clone())
        .with_display(Value::Null);
    let model = Scripted::rounds(vec![
        vec![call("k1", "ends", json!({})), done(100, 5)],
        vec![text("ok"), done(120, 5)],
    ]);
    let requests = model.script.clone();
    let tool = Ends {
        effect: ToolEffect::ReadOnly,
        end: Ok(output),
    };
    let run = Harness::new(model).tools(unasked().tool(tool)).run().await;

    assert_eq!(run.result("ends").images, [image]);
    let state = run.parts().into_iter().find_map(|part| match part {
        AssistantPart::Tool(call) => Some(call.state),
        _ => None,
    });
    let Some(ToolState::OutputAvailable { output, images, .. }) = state else {
        panic!("the call succeeded: {state:?}")
    };
    assert_eq!(output, Value::Null);
    assert_eq!(images[0].src, "data:image/png;base64,iVBORw0KGgo=");
    let next = serde_json::to_string(&requests.round_requests()[1].messages).unwrap();
    assert!(next.contains("cannot view images"), "{next}");
}

/// A write that refuses titles naming a credential, as a host refuses content its schema allows.
struct Picky {
    tool: Probe,
    refusal: Value,
}

#[async_trait]
impl Tool for Picky {
    fn name(&self) -> &str {
        self.tool.name()
    }

    fn description(&self) -> &str {
        self.tool.description()
    }

    fn input_schema(&self) -> Value {
        self.tool.input_schema()
    }

    fn effect(&self) -> ToolEffect {
        self.tool.effect()
    }

    fn check_input(&self, input: &Value) -> Result<(), ToolError> {
        match input["title"].as_str() {
            // Nothing ran: whatever the tool says, the call failed.
            Some(title) if title.contains("password") => {
                Err(ToolError::unknown(self.refusal.clone()))
            }
            _ => Ok(()),
        }
    }

    async fn call(&self, input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.tool.call(input, context).await
    }
}

#[tokio::test]
async fn an_input_its_tool_refuses_never_reaches_a_card_and_says_why_as_a_failed_call_does() {
    for refusal in [
        json!("no credentials here"),
        json!({ "code": "credential", "message": "no credentials here" }),
    ] {
        let tool = Probe::new("save_note", ToolEffect::Mutating);
        let calls = tool.calls.clone();
        let model = Scripted::rounds(vec![
            vec![
                call(
                    "k1",
                    "save_note",
                    json!({ "title": "the password is hunter2" }),
                ),
                done(100, 5),
            ],
            vec![text("I cannot store that."), done(120, 5)],
        ]);
        let picky = Picky {
            tool,
            refusal: refusal.clone(),
        };
        let run = Harness::new(model)
            .tools(ToolSet::new().tool(picky))
            .answer(InteractionAnswer::Approval(Verdict::Approved))
            .run()
            .await;
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(run.results(), [("save_note", ToolOutcome::Failed)]);
        assert_eq!(run.result("save_note").output, json!({ "error": refusal }));
        assert!(!run.kinds().contains(&"interaction_request"));
    }
}

#[tokio::test]
async fn an_approval_that_finds_the_lease_lost_never_runs() {
    let journal = Arc::new(Journal {
        refuse_renewal: Some(JournalOutcome::Superseded),
        ..Journal::default()
    });
    let tool = Probe::new("save_note", ToolEffect::Mutating);
    let calls = tool.calls.clone();
    let model = Scripted::rounds(vec![vec![call("k1", "save_note", json!({})), done(100, 5)]]);
    let run = Harness::new(model)
        .tools(ToolSet::new().tool(tool))
        .journal(journal)
        .answer(InteractionAnswer::Approval(Verdict::Approved))
        .run()
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(run.end(), TurnEnd::Interrupted(InterruptReason::Superseded));
    assert_eq!(run.results(), [("save_note", ToolOutcome::NotExecuted)]);
}

#[tokio::test]
async fn a_client_leaving_an_approval_card_ends_the_turn_without_running_the_tool() {
    let tool = Probe::new("save_note", ToolEffect::Mutating);
    let calls = tool.calls.clone();
    let model = Scripted::rounds(vec![vec![call("k1", "save_note", json!({})), done(100, 5)]]);
    let run = Harness::new(model)
        .tools(ToolSet::new().tool(tool))
        .leave_at(is_card)
        .run()
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(run.end(), TurnEnd::Interrupted(InterruptReason::ClientGone));
    assert_eq!(run.results(), [("save_note", ToolOutcome::NotExecuted)]);
    assert_eq!(
        run.parts().last(),
        Some(&AssistantPart::Notice {
            code: NoticeCode::ClientGone
        })
    );
}

#[tokio::test]
async fn a_question_card_hands_the_answers_back_to_the_model() {
    let model = Scripted::rounds(vec![
        vec![
            call(
                "k1",
                AskQuestion::NAME,
                // Bare-string options and `multiSelect` are prepared into the schema's shape.
                json!({ "questions": [{ "question": "Which system?", "options": ["erp", " crm "], "multiSelect": false }] }),
            ),
            done(100, 5),
        ],
        vec![text("Using the ERP."), done(120, 5)],
    ]);
    let answers = vec![
        Answer::new("q1")
            .with_selected(["o1"])
            .with_text("the new one"),
    ];
    let run = Harness::new(model)
        .tools(ToolSet::new().tool(AskQuestion))
        .answer(InteractionAnswer::Question(QuestionAnswer { answers }))
        .run()
        .await;
    let result = run.result(AskQuestion::NAME);
    assert_eq!(result.outcome, ToolOutcome::Succeeded);
    let [Interaction::Question { questions, .. }] = result.interactions.as_slice() else {
        panic!("expected one card of questions");
    };
    assert_eq!(questions[0].options()[1].label(), "crm");
    // The model reads what it asked and what was said, never an id.
    assert_eq!(
        result.output,
        json!({ "answers": [
            { "question": "Which system?", "selected": ["erp"], "text": "the new one" }
        ] })
    );
}

#[tokio::test]
async fn an_input_its_schema_refuses_stops_before_the_card_and_the_tool() {
    let tool = Probe::new("save_note", ToolEffect::Mutating);
    let calls = tool.calls.clone();
    let model = Scripted::rounds(vec![
        vec![
            call("k1", "save_note", json!({ "title": 7, "extra": true })),
            done(100, 5),
        ],
        vec![text("fixed"), done(120, 5)],
    ]);
    let run = Harness::new(model)
        .tools(ToolSet::new().tool(tool))
        .run()
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!run.kinds().contains(&"interaction_request"));
    let result = run.result("save_note");
    assert_eq!(result.outcome, ToolOutcome::Failed);
    assert!(result.output["error"]["violations"].is_array());
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
}

#[tokio::test]
async fn a_transient_failure_before_output_is_retried() {
    let model = Scripted::rounds(vec![
        vec![provider_error(
            529,
            r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#,
        )],
        vec![text("back"), done(100, 5)],
    ]);
    let run = Harness::new(model).run().await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert!(matches!(
        run.frames.first(),
        Some(Frame::Retry {
            attempt: 1,
            max_attempts: 3,
            code: FailureClass::Overloaded,
            ..
        })
    ));
}

#[tokio::test]
async fn retries_stop_at_the_attempt_limit() {
    let busy = || {
        vec![provider_error(
            503,
            r#"{"error":{"message":"unavailable"}}"#,
        )]
    };
    let run = Harness::new(Scripted::rounds(vec![busy(), busy(), busy()]))
        .run()
        .await;
    assert_eq!(
        run.end(),
        TurnEnd::Interrupted(InterruptReason::ProviderError {
            class: FailureClass::Overloaded
        })
    );
    assert_eq!(
        run.kinds().iter().filter(|kind| **kind == "retry").count(),
        2
    );
}

#[tokio::test]
async fn a_permanent_failure_is_not_retried_and_is_recorded() {
    let model = Scripted::rounds(vec![vec![provider_error(
        401,
        r#"{"error":{"message":"bad key"}}"#,
    )]]);
    let run = Harness::new(model).run().await;
    assert_eq!(
        run.end(),
        TurnEnd::Interrupted(InterruptReason::ProviderError {
            class: FailureClass::Authentication
        })
    );
    assert!(!run.kinds().contains(&"retry"));
    assert!(matches!(
        run.parts().last(),
        Some(AssistantPart::Error { code, .. }) if *code == TurnErrorCode::Provider(FailureClass::Authentication)
    ));
}

#[tokio::test]
async fn a_stream_cut_after_output_is_not_retried() {
    // No terminal record after some text: truncated, and the client already saw output.
    let model = Scripted::rounds(vec![vec![text("partial")]]);
    let run = Harness::new(model).run().await;
    assert_eq!(
        run.end(),
        TurnEnd::Interrupted(InterruptReason::ProviderError {
            class: FailureClass::Truncated
        })
    );
    let Some(Entry::Assistant(round)) = run.outcome.entries.last() else {
        panic!("the cut round is recorded")
    };
    assert_eq!(round.content, [AssistantContent::text("partial")]);
}

#[tokio::test]
async fn a_call_left_unfinished_is_a_truncated_round() {
    let model = Scripted::rounds(vec![vec![
        call_name("k1", "save_note"),
        call_arguments("k1", "{\"title\":"),
        done(100, 5),
    ]]);
    let tool = Probe::new("save_note", ToolEffect::Mutating);
    let calls = tool.calls.clone();
    let run = Harness::new(model).tools(unasked().tool(tool)).run().await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        run.end(),
        TurnEnd::Interrupted(InterruptReason::ProviderError {
            class: FailureClass::Truncated
        })
    );
    assert_eq!(run.results(), [("save_note", ToolOutcome::NotExecuted)]);
}

#[tokio::test]
async fn an_empty_reply_is_retried_as_transient() {
    let model = Scripted::rounds(vec![vec![done(100, 0)], vec![text("ok"), done(100, 2)]]);
    let run = Harness::new(model).run().await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert!(matches!(
        run.frames.first(),
        Some(Frame::Retry {
            code: FailureClass::EmptyResponse,
            ..
        })
    ));
}

#[tokio::test]
async fn a_stalled_stream_times_out_and_is_retried() {
    let model = Scripted::rounds(vec![vec![text("ok"), done(100, 2)]]).stall(None);
    let run = Harness::new(model)
        .policy(TurnPolicy {
            stall_timeout: Duration::from_millis(50),
            ..policy()
        })
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert!(matches!(
        run.frames.first(),
        Some(Frame::Retry {
            code: FailureClass::Timeout,
            ..
        })
    ));
}

#[tokio::test]
async fn a_length_stop_is_the_turns_finish_reason() {
    let model = Scripted::rounds(vec![vec![text("long…"), done_with(RoundFinish::Length)]]);
    let run = Harness::new(model).run().await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Length));
    assert_eq!(
        run.parts().last(),
        Some(&AssistantPart::Notice {
            code: NoticeCode::Length
        })
    );
}

#[tokio::test]
async fn a_cancel_mid_stream_commits_the_partial_round() {
    let model = Scripted::rounds(Vec::new()).stall(Some("partial"));
    let run = Harness::new(model).cancel_at(is_text_delta).run().await;
    assert_eq!(run.end(), TurnEnd::Interrupted(InterruptReason::Cancelled));
    assert_eq!(
        run.kinds(),
        [
            "step_start",
            "text_start",
            "text_delta",
            "text_end",
            "step_end",
            "abort",
            "usage",
            "finish",
        ]
    );
    assert_eq!(
        run.parts(),
        [
            AssistantPart::StepStart,
            AssistantPart::Text {
                text: "partial".into()
            },
            AssistantPart::Notice {
                code: NoticeCode::Cancelled
            },
        ]
    );
}

#[tokio::test]
async fn an_overrunning_mutating_call_is_recorded_unknown_and_stops_the_turn() {
    let model = Scripted::rounds(vec![vec![
        call("k1", "sync_remote", json!({})),
        done(100, 5),
    ]]);
    let run = Harness::new(model)
        .tools(
            unasked()
                .tool(Probe::new("sync_remote", ToolEffect::Mutating).slow(Duration::from_secs(60)))
                .max_tool_runtime(Duration::from_millis(50)),
        )
        .run()
        .await;
    assert_eq!(
        run.end(),
        TurnEnd::Interrupted(InterruptReason::ToolTimeout)
    );
    // What the model reads says that nobody saw the end, and nothing of a failure.
    let result = run.result("sync_remote");
    assert_eq!(result.outcome, ToolOutcome::Unknown);
    assert_eq!(result.output, json!({ "outcome": MAY_HAVE_HAPPENED }));
}

#[tokio::test]
async fn an_overrunning_read_is_an_error_value_and_the_turn_continues() {
    let model = Scripted::rounds(vec![
        vec![call("k1", "slow_read", json!({})), done(100, 5)],
        vec![text("gave up"), done(120, 5)],
    ]);
    let run = Harness::new(model)
        .tools(
            ToolSet::new()
                .tool(Probe::new("slow_read", ToolEffect::ReadOnly).slow(Duration::from_secs(60)))
                .max_tool_runtime(Duration::from_millis(50)),
        )
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(run.results(), [("slow_read", ToolOutcome::Failed)]);
}

#[tokio::test]
async fn a_group_tool_needs_its_group_loaded_first() {
    let tool = Probe::new("export_notes", ToolEffect::ReadOnly);
    let calls = tool.calls.clone();
    let model = Scripted::rounds(vec![
        vec![call("k1", "export_notes", json!({})), done(100, 5)],
        vec![
            call("k2", LOAD_TOOL_GROUP, json!({ "group": "export" })),
            done(110, 5),
        ],
        vec![call("k3", "export_notes", json!({})), done(120, 5)],
        vec![text("exported"), done(130, 5)],
    ]);
    let requests = model.script.clone();
    let run = Harness::new(model)
        .tools(
            ToolSet::new().group(
                ToolGroup::new("export", "Export notes to files.")
                    .instructions("Exports are CSV.")
                    .tool(tool),
            ),
        )
        .run()
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        run.results(),
        [
            ("export_notes", ToolOutcome::Failed),
            (LOAD_TOOL_GROUP, ToolOutcome::Succeeded),
            ("export_notes", ToolOutcome::Succeeded),
        ]
    );
    assert_eq!(
        run.result(LOAD_TOOL_GROUP).output["instructions"],
        "Exports are CSV."
    );
    assert_eq!(run.outcome.active_groups, ["export"]);
    // The group's tools reach the provider only after the load; the loader never changes.
    let requests = requests.round_requests();
    let names = |index: usize| -> Vec<String> {
        requests[index]
            .tools
            .iter()
            .map(|tool| tool.name.to_string())
            .collect()
    };
    assert_eq!(names(0), [LOAD_TOOL_GROUP]);
    assert_eq!(names(2), ["export_notes", LOAD_TOOL_GROUP]);
    assert_eq!(requests[0].tools[0], requests[2].tools[1]);
}

#[tokio::test]
async fn the_round_limit_finishes_the_turn_with_a_notice() {
    let rounds = (0..3)
        .map(|index| {
            vec![
                call(&format!("k{index}"), "list_notes", json!({})),
                done(100, 5),
            ]
        })
        .collect();
    let run = Harness::new(Scripted::rounds(rounds))
        .tools(ToolSet::new().tool(Probe::new("list_notes", ToolEffect::ReadOnly)))
        .policy(TurnPolicy {
            max_rounds: 3,
            ..policy()
        })
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::MaxRounds));
    assert_eq!(
        run.parts().last(),
        Some(&AssistantPart::Notice {
            code: NoticeCode::MaxRounds
        })
    );
}

#[tokio::test]
async fn tool_input_streams_under_one_id_before_the_call_completes() {
    let model = Scripted::rounds(vec![
        vec![
            call_name("k1", "list_notes"),
            call_arguments("k1", "{"),
            // Text after a call began keeps its place after the call — in the frames and in the
            // committed round alike (the parity check).
            text("while calling"),
            call_arguments("k1", "}"),
            call("k1", "list_notes", json!({})),
            done(100, 5),
        ],
        vec![text("done"), done(110, 5)],
    ]);
    let run = Harness::new(model)
        .tools(ToolSet::new().tool(Probe::new("list_notes", ToolEffect::ReadOnly)))
        .run()
        .await;
    let ids: Vec<&str> = run
        .frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::ToolInputStart { tool_call_id, .. }
            | Frame::ToolInputDelta { tool_call_id, .. }
            | Frame::ToolInputAvailable { tool_call_id, .. } => Some(tool_call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 4);
    assert!(
        ids.iter().all(|id| *id == ids[0]),
        "one call, one id: {ids:?}"
    );
    assert_eq!(run.results(), [("list_notes", ToolOutcome::Succeeded)]);
}

#[tokio::test]
async fn inline_think_splits_into_reasoning_for_providers_that_inline_it() {
    let model = Scripted::rounds(vec![vec![
        text("<think>plan"),
        text(" it</think>\n\nThe answer"),
        done(100, 5),
    ]]);
    let run = Harness::on(ProviderKind::Minimax, model, 200_000)
        .run()
        .await;
    assert_eq!(
        run.parts(),
        [
            AssistantPart::StepStart,
            AssistantPart::Reasoning {
                text: "plan it".into()
            },
            AssistantPart::Text {
                text: "The answer".into()
            },
        ]
    );
}

#[tokio::test]
async fn an_oversized_context_folds_before_the_request() {
    // 20 exchanges of ~4k tokens each against a 32k window: far over the threshold.
    let model = Scripted::rounds(vec![vec![text("fresh"), done(5_000, 5)]]).summaries(vec![Ok(
        Completion {
            text: "the memo".into(),
            finish: None,
            usage: Some(usage(30_000, 800)),
        },
    )]);
    let run = Harness::on(ProviderKind::Deepseek, model, 32_000)
        .history(filler(20, 8_000))
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(&run.kinds()[..2], ["compaction_start", "compaction_end"]);
    let fold = run.outcome.folds.first().expect("a fold");
    assert_eq!(fold.mode, CompactionMode::Summary);
    assert_eq!(fold.memo.as_deref(), Some("the memo"));
    // Nothing was shown yet: the seam sits before the turn's message.
    assert_eq!(fold.at, 40);
    assert!(fold.upto > 0 && fold.upto <= 40);
    assert!(matches!(
        run.derived().first(),
        Some(UiMessage::Compaction { .. })
    ));
    assert!(
        run.outcome
            .usage
            .iter()
            .any(|usage| usage.purpose == RequestPurpose::Compaction)
    );
}

#[tokio::test]
async fn a_full_gauge_with_nothing_to_fold_emits_no_fold() {
    // The provider reports the window nearly full, but the whole tail fits the recent budget:
    // there is nothing to fold, and a fold that did nothing would only be noise on the wire.
    let model = Scripted::rounds(vec![vec![text("short"), done(990_000, 5)]]);
    let run = Harness::on(ProviderKind::Deepseek, model, 1_000_000)
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert!(run.outcome.folds.is_empty());
    assert!(!run.kinds().contains(&"compaction_start"));
    assert!(!run.kinds().contains(&"compaction_end"));
}

#[tokio::test]
async fn a_fold_into_the_turn_takes_its_entries_out_of_the_context_only() {
    // Keeping one token verbatim, the fold after the turn cuts into the turn itself: its user
    // entry leaves the context — never the transcript.
    let model = Scripted::rounds(vec![vec![text("the answer"), done(990_000, 5)]])
        .summaries(vec![memo("the memo")]);
    let mut policy = policy();
    policy.compaction.keep_recent_tokens = 1;
    let run = Harness::on(ProviderKind::Deepseek, model, 1_000_000)
        .policy(policy)
        .run()
        .await;
    let fold = run.outcome.folds.first().expect("a fold");
    assert_eq!((fold.at, fold.upto), (2, 1));
    assert!(matches!(
        run.outcome.entries.as_slice(),
        [Entry::User(_), Entry::Assistant(_)]
    ));
    assert!(matches!(
        run.derived().first(),
        Some(UiMessage::User { .. })
    ));
}

#[tokio::test]
async fn a_fold_inside_the_turn_leaves_every_later_checkpoint_whole() {
    // The first round's report fills the window; the fold before the second round takes the
    // turn's user entry out of the context, and the checkpoint before the second call must still
    // hold the whole turn.
    let journal = Arc::new(Journal::default());
    let model = Scripted::rounds(vec![
        vec![call("c1", "save", json!({})), done(990_000, 5)],
        vec![call("c2", "save", json!({})), done(100, 5)],
        vec![text("saved twice"), done(100, 5)],
    ])
    .summaries(vec![memo("the memo")]);
    let mut policy = policy();
    policy.compaction.keep_recent_tokens = 1;
    let run = Harness::on(ProviderKind::Deepseek, model, 1_000_000)
        .tools(unasked().tool(Probe::new("save", ToolEffect::Mutating)))
        .journal(journal.clone())
        .policy(policy)
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(run.outcome.folds.len(), 1);
    let checkpoints = journal.checkpoints.lock().unwrap();
    assert!(checkpoints.len() > 3);
    for entries in checkpoints.iter() {
        assert!(
            matches!(entries.first(), Some(Entry::User(user)) if user.message_id == "m1"),
            "a checkpoint lost the turn's user entry: {entries:?}"
        );
    }
    assert!(matches!(run.outcome.entries.first(), Some(Entry::User(_))));
}

#[tokio::test]
async fn a_small_window_folds_a_history_larger_than_itself() {
    // Ten 1K-token entries against an 8K window: the policy's 20K of recent context would keep
    // all of it — the budget comes from the window instead.
    let model = Scripted::rounds(vec![vec![text("fits"), done(3_000, 5)]])
        .summaries(vec![memo("the memo")]);
    let summaries = model.script.clone();
    let run = Harness::on(ProviderKind::Deepseek, model, 8_192)
        .history(filler(5, 4_000))
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(run.outcome.folds.len(), 1);
    // The memo was asked for within a quarter of the room the window leaves, and the summary
    // request fits the window beside it.
    let request = summaries
        .summary_requests()
        .pop()
        .expect("a summary request");
    let cap = request.max_tokens.expect("the memo has a ceiling");
    assert!(cap <= (8_192 - 2_048) / 4, "{cap}");
    let prompt: u64 = request
        .messages
        .iter()
        .map(|message| serde_json::to_string(message).unwrap().len() as u64 / 4)
        .sum();
    assert!(prompt + cap <= 8_192, "{prompt} + {cap}");
}

#[tokio::test]
async fn the_context_document_outlives_a_fold_that_takes_the_turns_message() {
    // The first round's report fills the window; the fold before the second round takes the
    // turn's user message — which carried the context document — out of the context.
    let model = Scripted::rounds(vec![
        vec![call("c1", "save", json!({})), done(990_000, 5)],
        vec![text("saved"), done(100, 5)],
    ])
    .summaries(vec![memo("the memo")]);
    let requests = model.script.clone();
    let mut policy = policy();
    policy.compaction.keep_recent_tokens = 1;
    let run = Harness::on(ProviderKind::Deepseek, model, 1_000_000)
        .tools(unasked().tool(Probe::new("save", ToolEffect::Mutating)))
        .context("<environment>page=notes</environment>")
        .policy(policy)
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(run.outcome.folds.len(), 1);
    let requests = requests.round_requests();
    assert_eq!(requests.len(), 2);
    for (index, request) in requests.iter().enumerate() {
        assert!(
            format!("{:?}", request.messages).contains("page=notes"),
            "request {index} lost the context document"
        );
    }
    // Still never persisted.
    assert!(!format!("{:?}", run.outcome.entries).contains("page=notes"));
}

#[tokio::test]
async fn a_context_overflow_folds_once_and_retries() {
    let overflow = provider_error(
        400,
        r#"{"error":{"message":"This model's maximum context length is exceeded","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
    );
    let model = Scripted::rounds(vec![vec![overflow], vec![text("fits now"), done(100, 5)]])
        .summaries(vec![memo("memo")]);
    let run = Harness::on(ProviderKind::Deepseek, model, 1_000_000)
        .history(filler(6, 4_000))
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(run.outcome.folds.len(), 1);
    assert!(!run.kinds().contains(&"retry"));
}

#[tokio::test]
async fn a_failed_summary_folds_by_truncation_keeping_the_ledger() {
    let mut tail = filler(20, 8_000);
    tail.splice(
        2..2,
        [
            Entry::User(UserEntry {
                message_id: "h-save".into(),
                content: vec![UserContent::Text {
                    text: "save milk".into(),
                }],
            }),
            Entry::Assistant(AssistantEntry {
                origin: Origin {
                    provider: "deepseek".into(),
                    model: "test-model".into(),
                    wire: None,
                },
                content: vec![AssistantContent::ToolCall(
                    crate::transcript::ToolCallBlock {
                        call_id: "call_x".into(),
                        name: "save_note".into(),
                        input: json!({ "title": "milk" }),
                        provider: None,
                    },
                )],
                end: RoundEnd::ToolUse,
                usage: None,
            }),
            Entry::ToolResult(ToolResultEntry {
                call_id: "call_x".into(),
                name: "save_note".into(),
                mutating: true,
                interactions: vec![],
                outcome: ToolOutcome::Succeeded,
                output: json!({ "saved": true }),
                display: None,
                images: vec![],
                data: Vec::new(),
            }),
        ],
    );
    let model = Scripted::rounds(vec![vec![text("ok"), done(100, 5)]]).summaries(vec![Err(
        ProviderFailure::new(FailureClass::Network, "summarizer down"),
    )]);
    let run = Harness::on(ProviderKind::Deepseek, model, 32_000)
        .history(tail)
        .run()
        .await;
    let fold = run.outcome.folds.first().expect("a fold");
    assert_eq!(fold.mode, CompactionMode::Truncate);
    assert_eq!(fold.memo, None);
    assert_eq!(fold.ledger.len(), 1);
    assert_eq!(fold.ledger[0].tool, "save_note");
}

#[tokio::test]
async fn a_manual_compaction_seams_at_the_end() {
    let tail = filler(10, 8_000);
    let history = History {
        fold: None,
        length: u32::try_from(tail.len()).unwrap(),
        tail,
        occupancy: None,
    };
    let model = Scripted::rounds(Vec::new()).summaries(vec![memo("memo")]);
    let transport = Transport::scripted(
        ProviderKind::Deepseek,
        "test-model",
        profile(200_000),
        model.script,
    );
    let compacted = compact(
        &transport,
        &SummaryDirectives::default(),
        &policy(),
        "sys",
        &history,
    )
    .await
    .expect("something to fold");
    assert_eq!(compacted.fold.at, 20);
    assert_eq!(compacted.fold.memo.as_deref(), Some("memo"));
    assert_eq!(compacted.occupancy.source, UsageSource::Estimated);
}

#[tokio::test]
async fn time_parked_on_the_user_is_not_charged_to_the_tool_budget() {
    let model = Scripted::rounds(vec![
        vec![call("k1", "interview", json!({})), done(100, 5)],
        vec![text("thanks"), done(120, 5)],
    ]);
    let answers = vec![Answer::new("system").with_text("the ERP")];
    let run = Harness::new(model)
        .tools(
            ToolSet::new()
                .tool(Interviewer)
                .max_tool_runtime(Duration::from_millis(100)),
        )
        .answer(InteractionAnswer::Question(QuestionAnswer {
            answers: answers.clone(),
        }))
        .answer_after(Duration::from_millis(300))
        .run()
        .await;
    let result = run.result("interview");
    assert_eq!(result.outcome, ToolOutcome::Succeeded);
    assert_eq!(result.output, json!({ "answers": answers }));
}

#[tokio::test]
async fn a_client_leaving_during_the_first_token_wait_ends_the_turn_promptly() {
    let started = tokio::time::Instant::now();
    let run = Harness::new(Scripted::rounds(Vec::new()).stall(None))
        .leave_after(Duration::from_millis(50))
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Interrupted(InterruptReason::ClientGone));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(matches!(
        run.outcome.entries.as_slice(),
        [Entry::User(_), Entry::Assistant(_)]
    ));
}

#[tokio::test]
async fn a_cancel_mid_thought_commits_the_streamed_reasoning() {
    let model = Scripted::rounds(Vec::new()).stall(Some("<think>deliberating"));
    let run = Harness::on(ProviderKind::Minimax, model, 200_000)
        .cancel_at(|frame| matches!(frame, Frame::ReasoningDelta { .. }))
        .run()
        .await;
    assert_eq!(run.end(), TurnEnd::Interrupted(InterruptReason::Cancelled));
    assert_eq!(
        run.parts(),
        [
            AssistantPart::StepStart,
            AssistantPart::Reasoning {
                text: "deliberating".into()
            },
            AssistantPart::Notice {
                code: NoticeCode::Cancelled
            },
        ]
    );
}

#[tokio::test]
async fn a_panicking_tool_ends_its_call_not_the_turn() {
    for (effect, outcome) in [
        (ToolEffect::ReadOnly, ToolOutcome::Failed),
        (ToolEffect::Mutating, ToolOutcome::Unknown),
    ] {
        let model = Scripted::rounds(vec![
            vec![call("k1", "flaky", json!({})), done(100, 5)],
            vec![text("It failed; let me check."), done(120, 5)],
        ]);
        let run = Harness::new(model)
            .tools(unasked().tool(Panicker(effect)))
            .run()
            .await;
        assert_eq!(run.end(), TurnEnd::Finished(FinishReason::Stop));
        assert_eq!(run.results(), [("flaky", outcome)]);
        if effect == ToolEffect::Mutating {
            // Nobody saw the end: there is no error of the tool's to show.
            assert_eq!(
                run.result("flaky").output,
                json!({ "outcome": MAY_HAVE_HAPPENED })
            );
        }
    }
}
