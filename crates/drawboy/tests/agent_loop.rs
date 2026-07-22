//! End-to-end agent-loop tests against the scripted in-process provider (`drawboy::mock`): real
//! HTTP, real SSE bytes, rig's real client/decoder and the real turn orchestration — only the
//! model is fake.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use axum::http::StatusCode;
use drawboy::mock::{
    ScriptedResponse, finish_chunk, finish_chunk_with_usage, reasoning_chunk, sse, start_mock,
    text_chunk, tool_call_chunk,
};
use drawboy::{
    ActivatedGroups, AssistantError, CheckpointOutcome, ExecutionCursor, Frame, InteractionBroker,
    InteractionContext, InteractionKind, InteractionPauses, Lexicon, Message, ProviderKind,
    RequiresApproval, Tool, ToolGroup, ToolSet, TurnCheckpoint, UsageSource, always_current_lease,
    no_checkpoint, run_turn,
};
use serde_json::{Value, json};
use tokio::sync::{Mutex, mpsc};

/// A host-supplied system prompt (drawboy ships none — the prompt is the host's contract).
const SYSTEM: &str = "You are the test assistant. Answer in one sentence.";

fn lexicon() -> Lexicon {
    Lexicon::default()
}

struct ListNotes;

#[async_trait]
impl Tool for ListNotes {
    fn name(&self) -> &str {
        "list_notes"
    }
    fn description(&self) -> &str {
        "List notes."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    async fn call(&self, _input: Value) -> Value {
        json!({ "notes": [{ "title": "orders" }] })
    }
}

fn test_tools() -> ToolSet {
    ToolSet::new(vec![Box::new(ListNotes)])
}

async fn collect(mut receiver: mpsc::Receiver<Frame>) -> Vec<Frame> {
    let mut frames = Vec::new();
    while let Some(frame) = receiver.recv().await {
        frames.push(frame);
    }
    frames
}

fn kind_of(frame: &Frame) -> &'static str {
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
        Frame::ToolInputAvailable { .. } => "tool_input_available",
        Frame::ToolOutputAvailable { .. } => "tool_output_available",
        Frame::ToolOutputError { .. } => "tool_output_error",
        Frame::ToolOutputDenied { .. } => "tool_output_denied",
        Frame::InteractionRequest { .. } => "interaction_request",
        Frame::InteractionResolved { .. } => "interaction_resolved",
        Frame::Usage { .. } => "usage",
        Frame::CompactionStart => "compaction_start",
        Frame::CompactionEnd { .. } => "compaction_end",
        Frame::Data { .. } => "data",
        Frame::Error { .. } => "error",
        Frame::Abort { .. } => "abort",
        Frame::Finish => "finish",
    }
}

#[tokio::test]
async fn full_turn_with_a_tool_round() {
    let (provider, config) = start_mock(vec![
        sse(&[
            reasoning_chunk("need the note list"),
            tool_call_chunk("list_notes", "call_1", "{}"),
            finish_chunk("tool_calls"),
        ]),
        sse(&[
            text_chunk("共有"),
            text_chunk(" 1 条笔记。"),
            finish_chunk_with_usage("stop", 1_200, 45),
        ]),
    ])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, receiver) = mpsc::channel(64);

    {
        let events = sender;
        run_turn(
            &config,
            SYSTEM,
            Some("<environment_context>note orders is open</environment_context>"),
            test_tools(),
            &mut history,
            Message::user("有哪些笔记？"),
            &events,
            no_checkpoint(),
            &lexicon(),
        )
        .await
        .expect("turn should complete");
    }

    // Frames: a step with the reasoning block and the tool round, then a step with the reply
    // text — block-scoped, step-wrapped, closed by the usage snapshot.
    let frames = collect(receiver).await;
    let kinds: Vec<&str> = frames.iter().map(kind_of).collect();
    assert_eq!(
        kinds,
        vec![
            "step_start",
            "reasoning_start",
            "reasoning_delta",
            "reasoning_end",
            "tool_input_available",
            "tool_output_available",
            "step_end",
            "step_start",
            "text_start",
            "text_delta",
            "text_delta",
            "text_end",
            "step_end",
            "usage",
        ]
    );
    // Text deltas share one block id; the reasoning block has its own.
    let text_ids: Vec<&str> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::TextDelta { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text_ids, vec!["b2", "b2"]);
    // The gauge snapshot carries the provider's own numbers for the final round.
    match frames.last() {
        Some(Frame::Usage { used, max, source }) => {
            assert_eq!(*used, 1_245);
            // The gauge denominator is the model-data resolution, not the provider default.
            assert_eq!(
                *max,
                drawboy::resolve_model(ProviderKind::Deepseek, "deepseek-v4-pro", None, false)
                    .window
            );
            assert_eq!(*source, UsageSource::Reported);
        }
        other => panic!("expected a usage snapshot, got {other:?}"),
    }
    match &frames[5] {
        Frame::ToolOutputAvailable { name, summary, .. } => {
            assert_eq!(name, "list_notes");
            assert!(summary.contains("orders"));
        }
        other => panic!("expected tool output, got {other:?}"),
    }

    // History came back from rig's FinalResponse: user → assistant(tool call) → tool result →
    // final assistant text.
    assert!(history.len() >= 4, "history: {history:?}");
    assert!(matches!(history.first(), Some(Message::User { .. })));
    let Some(Message::Assistant { content, .. }) = history.last() else {
        panic!("history must end with the assistant reply");
    };
    let text = content
        .iter()
        .filter_map(|item| match item {
            rig::message::AssistantContent::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<String>();
    assert_eq!(text, "共有 1 条笔记。");

    // The second request carried the tool result back to the provider.
    let requests = provider.requests().await;
    assert_eq!(requests.len(), 2);
    let second = requests[1]["messages"].as_array().unwrap();
    assert!(
        second
            .iter()
            .any(|message| message["role"] == json!("tool")),
        "second request must carry the tool result: {second:?}"
    );
    // And the tool definitions + system prompt rode along on both requests.
    assert_eq!(
        requests[0]["tools"][0]["function"]["name"],
        json!("list_notes")
    );
}

#[tokio::test]
async fn a_completed_tool_round_is_checkpointed_before_the_turn_ends() {
    let (_, config) = start_mock(vec![
        sse(&[
            tool_call_chunk("list_notes", "call_1", "{}"),
            finish_chunk("tool_calls"),
        ]),
        sse(&[text_chunk("完成"), finish_chunk("stop")]),
    ])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, _receiver) = mpsc::channel(64);

    // Record every checkpoint invocation: one per completed tool round, carrying the turn's
    // messages so far in the abort-commit shape.
    let seen: Arc<Mutex<Vec<Vec<Message>>>> = Arc::new(Mutex::new(Vec::new()));
    let checkpoint: TurnCheckpoint = {
        let seen = seen.clone();
        Arc::new(move |messages| {
            let seen = seen.clone();
            Box::pin(async move {
                seen.lock().await.push(messages);
                CheckpointOutcome::Persisted
            })
        })
    };

    run_turn(
        &config,
        SYSTEM,
        None,
        test_tools(),
        &mut history,
        Message::user("有哪些笔记？"),
        &sender,
        checkpoint,
        &lexicon(),
    )
    .await
    .expect("turn should complete");

    let seen = seen.lock().await;
    assert_eq!(seen.len(), 1, "one checkpoint per completed tool round");
    let messages = &seen[0];
    assert!(
        matches!(messages.first(), Some(Message::User { .. })),
        "a checkpoint starts at the user message"
    );
    assert_eq!(
        messages.len(),
        3,
        "user message + tool call + tool result: {messages:?}"
    );
}

/// A mutating tool that records whether it ever ran — the record-before-execute probe.
struct MutatingProbe {
    executed: Arc<AtomicBool>,
}

#[async_trait]
impl Tool for MutatingProbe {
    fn name(&self) -> &str {
        "save_note"
    }
    fn description(&self) -> &str {
        "Save a note."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn call(&self, _input: Value) -> Value {
        self.executed.store(true, Ordering::SeqCst);
        json!({ "saved": true })
    }
}

/// A mutating tool that records that it started and never returns — the tool-budget backstop's
/// probe.
struct StuckProbe {
    started: Arc<AtomicBool>,
}

#[async_trait]
impl Tool for StuckProbe {
    fn name(&self) -> &str {
        "save_note"
    }
    fn description(&self) -> &str {
        "Save a note."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn call(&self, _input: Value) -> Value {
        self.started.store(true, Ordering::SeqCst);
        std::future::pending::<()>().await;
        unreachable!("a stuck tool never returns")
    }
}

fn tool_result_text_of(message: &Message) -> Option<String> {
    let Message::User { content } = message else {
        return None;
    };
    content.iter().find_map(|item| match item {
        rig::message::UserContent::ToolResult(result) => {
            result.content.iter().find_map(|part| match part {
                rig::message::ToolResultContent::Text(text) => Some(text.text.clone()),
                _ => None,
            })
        }
        _ => None,
    })
}

#[tokio::test]
async fn a_mutating_tool_is_checkpointed_before_it_executes() {
    let (_, config) = start_mock(vec![
        sse(&[
            tool_call_chunk("save_note", "call_1", "{}"),
            finish_chunk("tool_calls"),
        ]),
        sse(&[text_chunk("已保存"), finish_chunk("stop")]),
    ])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, _receiver) = mpsc::channel(64);
    let executed = Arc::new(AtomicBool::new(false));

    // Each checkpoint records the payload AND whether the tool had already run at write time —
    // the intent checkpoint must observe `executed == false` (record strictly before effect).
    #[allow(clippy::type_complexity)]
    let seen: Arc<Mutex<Vec<(bool, Vec<Message>)>>> = Arc::new(Mutex::new(Vec::new()));
    let checkpoint: TurnCheckpoint = {
        let seen = seen.clone();
        let executed = executed.clone();
        Arc::new(move |messages| {
            let seen = seen.clone();
            let executed = executed.clone();
            Box::pin(async move {
                seen.lock()
                    .await
                    .push((executed.load(Ordering::SeqCst), messages));
                CheckpointOutcome::Persisted
            })
        })
    };

    run_turn(
        &config,
        SYSTEM,
        None,
        ToolSet::new(vec![Box::new(MutatingProbe {
            executed: executed.clone(),
        })]),
        &mut history,
        Message::user("保存笔记"),
        &sender,
        checkpoint,
        &lexicon(),
    )
    .await
    .expect("turn should complete");

    assert!(executed.load(Ordering::SeqCst), "the tool did run");
    let seen = seen.lock().await;
    assert_eq!(
        seen.len(),
        2,
        "an intent checkpoint before execution, a round checkpoint after"
    );
    let (ran_at_intent, intent) = &seen[0];
    assert!(
        !ran_at_intent,
        "the intent checkpoint must land BEFORE the tool executes"
    );
    let placeholder = tool_result_text_of(&intent[2]).expect("intent carries a tool result");
    assert!(
        placeholder.contains("may or may not have happened"),
        "the pending call closes with the result-unknown placeholder: {placeholder}"
    );
    let (ran_at_round, round) = &seen[1];
    assert!(ran_at_round, "the round checkpoint follows execution");
    let result = tool_result_text_of(&round[2]).expect("round carries the real result");
    assert!(
        result.contains("saved"),
        "the real result overwrites the placeholder: {result}"
    );
}

#[tokio::test]
async fn an_unpersistable_intent_aborts_the_turn_before_the_tool_runs() {
    let (provider, config) = start_mock(vec![
        sse(&[
            tool_call_chunk("save_note", "call_1", "{}"),
            finish_chunk("tool_calls"),
        ]),
        sse(&[text_chunk("不应到达"), finish_chunk("stop")]),
    ])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, _receiver) = mpsc::channel(64);
    let executed = Arc::new(AtomicBool::new(false));

    let checkpoint: TurnCheckpoint =
        Arc::new(|_| Box::pin(async { CheckpointOutcome::Unavailable }));

    let error = run_turn(
        &config,
        SYSTEM,
        None,
        ToolSet::new(vec![Box::new(MutatingProbe {
            executed: executed.clone(),
        })]),
        &mut history,
        Message::user("保存笔记"),
        &sender,
        checkpoint,
        &lexicon(),
    )
    .await
    .expect_err("an unpersistable intent fails the turn");

    assert!(
        matches!(error, AssistantError::AuditUnavailable),
        "got {error:?}"
    );
    assert!(
        !executed.load(Ordering::SeqCst),
        "the mutation must NOT run when its record cannot land"
    );
    assert_eq!(
        provider.calls(),
        1,
        "the turn stops — no further provider rounds"
    );
    // The abort commit still lands the user message; the never-executed call is dropped (an
    // orphan tool_use would be rejected by providers, and its side effect never ran).
    assert!(matches!(history.first(), Some(Message::User { .. })));
    assert!(
        !history
            .iter()
            .any(|message| tool_result_text_of(message).is_some()),
        "no tool result is fabricated for a tool that never ran"
    );
}

#[tokio::test]
async fn provider_error_is_surfaced_and_commits_the_user_message() {
    let (_, config) = start_mock(vec![ScriptedResponse::Error(
        StatusCode::UNAUTHORIZED,
        json!({ "error": { "message": "invalid api key", "type": "authentication_error" } }),
    )])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, _receiver) = mpsc::channel(64);

    let error = run_turn(
        &config,
        SYSTEM,
        None,
        test_tools(),
        &mut history,
        Message::user("hi"),
        &sender,
        no_checkpoint(),
        &lexicon(),
    )
    .await
    .expect_err("turn should fail");
    assert!(
        matches!(error, AssistantError::Provider(_)),
        "got {error:?}"
    );

    // The abort commit keeps the user message so a fresh session's first turn isn't lost.
    assert_eq!(history.len(), 1);
    assert!(matches!(history.first(), Some(Message::User { .. })));
}

#[tokio::test]
async fn empty_completion_is_surfaced_as_an_error_not_a_silent_dead_end() {
    // A clean stream that carries no text and no tool call (a flaky relay handing back an empty
    // response) must not vanish silently — it surfaces as a retryable provider error, and the
    // user message is still committed.
    let (_, config) = start_mock(vec![sse(&[finish_chunk("stop")])]).await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, receiver) = mpsc::channel(64);

    let error = run_turn(
        &config,
        SYSTEM,
        None,
        test_tools(),
        &mut history,
        Message::user("hi"),
        &sender,
        no_checkpoint(),
        &lexicon(),
    )
    .await
    .expect_err("an empty completion is a failed turn");
    assert!(
        matches!(error, AssistantError::Provider(_)),
        "got {error:?}"
    );

    drop(sender);
    let frames = collect(receiver).await;
    // No text ever streamed; the turn produced no user-visible assistant content.
    assert!(!frames.iter().any(|frame| kind_of(frame) == "text_delta"));

    // The user message is committed (a fresh session's first turn is never lost), with no
    // hollow assistant reply appended.
    assert_eq!(history.len(), 1);
    assert!(matches!(history.first(), Some(Message::User { .. })));
}

#[tokio::test]
async fn dropped_receiver_cancels_with_a_coherent_partial_commit() {
    let (_, config) = start_mock(vec![sse(&[text_chunk("部分回复"), finish_chunk("stop")])]).await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, receiver) = mpsc::channel(64);
    drop(receiver);

    let error = run_turn(
        &config,
        SYSTEM,
        None,
        test_tools(),
        &mut history,
        Message::user("hi"),
        &sender,
        no_checkpoint(),
        &lexicon(),
    )
    .await
    .expect_err("turn should be cancelled");
    assert!(matches!(error, AssistantError::ClientGone));
    assert!(!history.is_empty(), "the user message must be committed");
    assert!(matches!(history.first(), Some(Message::User { .. })));
}

#[tokio::test]
async fn a_cancel_mid_reasoning_commits_the_streamed_think() {
    // Reasoning streamed before the client went away must survive the abort-commit: the
    // restored session shows the interrupted think (interruption marker attached), and the
    // model's next turn sees a cut-off reply — not an unanswered question it should answer all
    // over again.
    let (_, config) = start_mock(vec![sse(&[
        reasoning_chunk("内部思路"),
        text_chunk("部分回复"),
        text_chunk("其余内容"),
        finish_chunk("stop"),
    ])])
    .await;
    let mut history: Vec<Message> = Vec::new();
    // Capacity 1 keeps the loop in lockstep with the reader, so the drop below lands while the
    // reply is still streaming.
    let (sender, mut receiver) = mpsc::channel(1);

    let reader = tokio::spawn(async move {
        while let Some(frame) = receiver.recv().await {
            if kind_of(&frame) == "text_delta" {
                // The client goes away right after the first reply token.
                break;
            }
        }
    });

    let error = run_turn(
        &config,
        SYSTEM,
        None,
        test_tools(),
        &mut history,
        Message::user("想一想"),
        &sender,
        no_checkpoint(),
        &lexicon(),
    )
    .await
    .expect_err("turn should be cancelled");
    assert!(matches!(error, AssistantError::ClientGone), "got {error:?}");
    reader.await.expect("reader finishes");

    let Some(rig::message::Message::Assistant { content, .. }) = history.last() else {
        panic!("the interrupted turn must commit a trailing assistant message");
    };
    let items: Vec<rig::message::AssistantContent> = content.clone().into_iter().collect();
    let reasoning = items.iter().find_map(|item| match item {
        rig::message::AssistantContent::Reasoning(reasoning) => Some(
            reasoning
                .content
                .iter()
                .filter_map(|piece| match piece {
                    rig::message::ReasoningContent::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<String>(),
        ),
        _ => None,
    });
    assert_eq!(
        reasoning.as_deref(),
        Some("内部思路"),
        "the streamed think must be committed"
    );
    let text = items.iter().find_map(|item| match item {
        rig::message::AssistantContent::Text(text) => Some(text.text.clone()),
        _ => None,
    });
    let text = text.expect("the marked partial reply must be committed");
    assert!(text.contains("部分回复"), "got {text:?}");
    assert!(
        text.contains(&lexicon().interruption_marker),
        "the text must carry the interruption marker, got {text:?}"
    );
}

#[tokio::test]
async fn a_disconnect_aborts_promptly_even_during_the_first_token_wait() {
    // The provider never answers — the worst-case first-token wait. A dropped receiver must
    // abort the turn eagerly (the closed-channel signal), not only when a send eventually
    // fails: before this, a cancelled SSE held the turn lease for the whole stall window.
    let (_, config) = start_mock(vec![ScriptedResponse::Hang]).await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, receiver) = mpsc::channel(64);
    drop(receiver);

    let error = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run_turn(
            &config,
            SYSTEM,
            None,
            test_tools(),
            &mut history,
            Message::user("hi"),
            &sender,
            no_checkpoint(),
            &lexicon(),
        ),
    )
    .await
    .expect("the abort must not wait out the stall timeout")
    .expect_err("turn should be cancelled");
    assert!(matches!(error, AssistantError::ClientGone), "got {error:?}");
    assert!(matches!(history.first(), Some(Message::User { .. })));
}

#[tokio::test]
async fn a_tool_exceeding_its_runtime_budget_aborts_with_the_result_unknown_record() {
    // The tool starts and never returns. The pending-call poll must be bounded by the tool
    // budget (never the shorter event-stall bound — a legitimately long tool would be cancelled
    // mid-side-effect), and the expiry must commit the call closed with the result-unknown
    // placeholder: dropping it would erase the record of a side effect that may have begun.
    let (_, config) = start_mock(vec![sse(&[
        tool_call_chunk("save_note", "call_1", "{}"),
        finish_chunk("tool_calls"),
    ])])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, _receiver) = mpsc::channel(64);
    let started = Arc::new(AtomicBool::new(false));

    let error = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run_turn(
            &config,
            SYSTEM,
            None,
            ToolSet::new(vec![Box::new(StuckProbe {
                started: started.clone(),
            })])
            .with_max_tool_runtime(std::time::Duration::from_millis(300)),
            &mut history,
            Message::user("保存笔记"),
            &sender,
            no_checkpoint(),
            &lexicon(),
        ),
    )
    .await
    .expect("the tool budget must bound the pending poll")
    .expect_err("a stuck tool fails the turn");

    assert!(
        matches!(error, AssistantError::ToolTimeout(_)),
        "got {error:?}"
    );
    assert!(
        started.load(Ordering::SeqCst),
        "the tool had begun executing when the budget expired"
    );
    let placeholder = history
        .iter()
        .find_map(tool_result_text_of)
        .expect("the maybe-executed call commits closed with a tool result");
    assert!(
        placeholder.contains("may or may not have happened"),
        "the result-unknown placeholder is the committed verdict: {placeholder}"
    );
}

#[tokio::test]
async fn an_unanswered_approval_wait_is_not_charged_against_the_tool_budget() {
    // The approval card parks the tool BEFORE it executes, and a human decision has no
    // deadline: with a 300ms tool budget, an approval arriving only after ~900ms must still run
    // the tool and complete the turn. Charging the wait against the budget aborted exactly this
    // shape at 300ms — with a false "may have executed" record for a mutation whose approval
    // never even arrived.
    let (_, config) = start_mock(vec![
        sse(&[
            tool_call_chunk("save_note", "call_1", "{}"),
            finish_chunk("tool_calls"),
        ]),
        sse(&[text_chunk("已保存"), finish_chunk("stop")]),
    ])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, mut receiver) = mpsc::channel(64);
    let executed = Arc::new(AtomicBool::new(false));
    let context = InteractionContext {
        broker: Arc::new(InteractionBroker::new()),
        frames: sender.clone(),
        pauses: InteractionPauses::new(),
        cursor: ExecutionCursor::new(),
    };
    let broker = context.broker.clone();
    let tools = ToolSet::new(vec![Box::new(RequiresApproval::new(
        Box::new(MutatingProbe {
            executed: executed.clone(),
        }),
        context.clone(),
        always_current_lease(),
    ))])
    .with_max_tool_runtime(std::time::Duration::from_millis(300))
    .with_interaction_context(&context);
    // The test's own context copy holds a frame-sender clone; drop it so the channel closes
    // (and the approver's recv loop ends) once the turn's senders are gone.
    drop(context);

    // The operator: sees the card (bound to the executing call by the cursor), thinks for 3×
    // the tool budget, then approves.
    let approver = tokio::spawn(async move {
        loop {
            match receiver.recv().await {
                Some(Frame::InteractionRequest {
                    id,
                    kind,
                    tool_call_id,
                    ..
                }) => {
                    assert_eq!(kind, InteractionKind::Approval);
                    assert_eq!(
                        tool_call_id.as_deref(),
                        Some("call_1"),
                        "the cursor binds the card to the executing call"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
                    assert!(broker.resolve(&id, json!({"approved": true})));
                }
                Some(_) => continue,
                None => break,
            }
        }
    });

    run_turn(
        &config,
        SYSTEM,
        None,
        tools,
        &mut history,
        Message::user("保存笔记"),
        &sender,
        no_checkpoint(),
        &lexicon(),
    )
    .await
    .expect("an approval slower than the tool budget must not abort the turn");
    assert!(
        executed.load(Ordering::SeqCst),
        "the approved tool ran to completion"
    );

    drop(sender);
    approver.await.unwrap();
}

#[tokio::test]
async fn a_denied_approval_streams_a_denied_output_frame() {
    let (_, config) = start_mock(vec![
        sse(&[
            tool_call_chunk("save_note", "call_1", "{}"),
            finish_chunk("tool_calls"),
        ]),
        sse(&[text_chunk("好的，不执行。"), finish_chunk("stop")]),
    ])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, mut receiver) = mpsc::channel(64);
    let executed = Arc::new(AtomicBool::new(false));
    let context = InteractionContext {
        broker: Arc::new(InteractionBroker::new()),
        frames: sender.clone(),
        pauses: InteractionPauses::new(),
        cursor: ExecutionCursor::new(),
    };
    let broker = context.broker.clone();
    let tools = ToolSet::new(vec![Box::new(RequiresApproval::new(
        Box::new(MutatingProbe {
            executed: executed.clone(),
        }),
        context.clone(),
        always_current_lease(),
    ))])
    .with_interaction_context(&context);
    // Drop the test's context copy (it holds a frame-sender clone) so the collector's recv
    // loop ends when the turn's senders are gone.
    drop(context);

    let frames_task = tokio::spawn(async move {
        let mut frames = Vec::new();
        while let Some(frame) = receiver.recv().await {
            if let Frame::InteractionRequest { id, .. } = &frame {
                assert!(broker.resolve(id, json!({"approved": false})));
            }
            frames.push(frame);
        }
        frames
    });

    run_turn(
        &config,
        SYSTEM,
        None,
        tools,
        &mut history,
        Message::user("保存笔记"),
        &sender,
        no_checkpoint(),
        &lexicon(),
    )
    .await
    .expect("a denial continues the turn (the model reads the verdict)");
    assert!(!executed.load(Ordering::SeqCst), "denied tools never run");

    drop(sender);
    let frames = frames_task.await.unwrap();
    let kinds: Vec<&str> = frames.iter().map(kind_of).collect();
    // The card resolves, then the denied output — never a generic error frame.
    assert!(kinds.contains(&"interaction_resolved"), "got {kinds:?}");
    assert!(kinds.contains(&"tool_output_denied"), "got {kinds:?}");
    assert!(!kinds.contains(&"tool_output_error"), "got {kinds:?}");
}

#[tokio::test]
async fn inline_think_tags_split_into_reasoning_blocks() {
    let (_, config) = start_mock(vec![sse(&[
        text_chunk("<think>先看"),
        text_chunk("列表</think>正文"),
        finish_chunk("stop"),
    ])])
    .await;
    let mut history: Vec<Message> = Vec::new();
    let (sender, receiver) = mpsc::channel(64);

    {
        let events = sender;
        run_turn(
            &config,
            SYSTEM,
            None,
            test_tools(),
            &mut history,
            Message::user("hi"),
            &events,
            no_checkpoint(),
            &lexicon(),
        )
        .await
        .expect("turn should complete");
    }

    let frames = collect(receiver).await;
    let reasoning: String = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::ReasoningDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    let text: String = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::TextDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, "先看列表");
    assert_eq!(text, "正文");
    // The reasoning block closed before the text block opened.
    let kinds: Vec<&str> = frames.iter().map(kind_of).collect();
    let reasoning_end = kinds.iter().position(|kind| *kind == "reasoning_end");
    let text_start = kinds.iter().position(|kind| *kind == "text_start");
    assert!(reasoning_end < text_start, "got {kinds:?}");
    // No usage chunk was scripted, so the closing snapshot falls back to the local estimate.
    assert!(matches!(
        frames.last(),
        Some(Frame::Usage {
            source: UsageSource::Estimated,
            ..
        })
    ));
}

/// A deferred, MUTATING tool: proves mid-turn registration reaches the wire natively and that
/// the intent-checkpoint machinery covers tools loaded through a group.
struct DeferredProbe {
    executed: Arc<AtomicBool>,
}

#[async_trait]
impl Tool for DeferredProbe {
    fn name(&self) -> &str {
        "probe_deferred"
    }
    fn description(&self) -> &str {
        "A deferred probe with side effects."
    }
    fn input_schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn mutating(&self) -> bool {
        true
    }
    async fn call(&self, _input: Value) -> Value {
        self.executed.store(true, Ordering::SeqCst);
        json!({ "ok": true })
    }
}

/// The tool names one captured request body advertised (OpenAI-dialect
/// `tools[].function.name`).
fn request_tool_names(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool.pointer("/function/name"))
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_deferred_group_loads_mid_turn_and_its_tools_run_natively() {
    let (provider, config) = start_mock(vec![
        // Round 1: only the core (+ the meta tool) is on the wire; the model loads the group.
        sse(&[
            tool_call_chunk("load_tool_group", "call_1", r#"{"group":"probing"}"#),
            finish_chunk("tool_calls"),
        ]),
        // Round 2: the freshly loaded tool is called natively — by name, no indirection.
        sse(&[
            tool_call_chunk("probe_deferred", "call_2", "{}"),
            finish_chunk("tool_calls"),
        ]),
        sse(&[text_chunk("探测完成。"), finish_chunk("stop")]),
    ])
    .await;

    let executed = Arc::new(AtomicBool::new(false));
    let activated = ActivatedGroups::new();
    let tools = ToolSet::new(vec![Box::new(ListNotes)]).with_deferred_groups(
        vec![ToolGroup {
            id: "probing".into(),
            summary: "Deferred probing tools.".into(),
            tools: vec![Box::new(DeferredProbe {
                executed: executed.clone(),
            })],
        }],
        activated.clone(),
    );

    // Record every checkpoint with whether the probe had run yet: the deferred tool is
    // mutating, so the intent checkpoint must fire BEFORE it executes even though it was not
    // registered when the turn started.
    #[allow(clippy::type_complexity)]
    let seen: Arc<Mutex<Vec<(bool, Vec<Message>)>>> = Arc::new(Mutex::new(Vec::new()));
    let checkpoint: TurnCheckpoint = {
        let seen = seen.clone();
        let executed = executed.clone();
        Arc::new(move |messages| {
            let seen = seen.clone();
            let executed = executed.clone();
            Box::pin(async move {
                seen.lock()
                    .await
                    .push((executed.load(Ordering::SeqCst), messages));
                CheckpointOutcome::Persisted
            })
        })
    };

    let mut history: Vec<Message> = Vec::new();
    let (sender, receiver) = mpsc::channel(64);
    {
        let events = sender;
        run_turn(
            &config,
            SYSTEM,
            None,
            tools,
            &mut history,
            Message::user("探测一下"),
            &events,
            checkpoint,
            &lexicon(),
        )
        .await
        .expect("turn should complete");
    }

    // The side effect really ran, and the session's sticky set records the group.
    assert!(executed.load(Ordering::SeqCst));
    assert_eq!(activated.snapshot(), vec!["probing".to_owned()]);

    // Wire truth: round 1 advertised core + meta but NOT the deferred tool; round 2 did.
    let requests = provider.requests().await;
    assert_eq!(requests.len(), 3);
    let first = request_tool_names(&requests[0]);
    assert!(first.contains(&"list_notes".to_owned()));
    assert!(first.contains(&"load_tool_group".to_owned()));
    assert!(!first.contains(&"probe_deferred".to_owned()));
    let second = request_tool_names(&requests[1]);
    assert!(second.contains(&"probe_deferred".to_owned()));

    // The intent checkpoint fired before the deferred mutation executed: some checkpoint
    // carries the pending probe_deferred call with executed still false.
    let seen = seen.lock().await;
    assert!(
        seen.iter().any(|(executed_at_write, messages)| {
            !executed_at_write
                && messages.iter().any(|message| match message {
                    Message::Assistant { content, .. } => content.iter().any(|item| {
                        matches!(
                            item,
                            rig::message::AssistantContent::ToolCall(call)
                                if call.function.name == "probe_deferred"
                        )
                    }),
                    _ => false,
                })
        }),
        "no intent checkpoint observed the deferred mutating call before execution"
    );

    // The client saw both rounds as ordinary tool frames.
    let frames = collect(receiver).await;
    let calls: Vec<String> = frames
        .iter()
        .filter_map(|frame| match frame {
            Frame::ToolInputAvailable { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec!["load_tool_group", "probe_deferred"]);
    let loaded_result = frames
        .iter()
        .find_map(|frame| match frame {
            Frame::ToolOutputAvailable { name, summary, .. } if name == "load_tool_group" => {
                Some(summary.clone())
            }
            _ => None,
        })
        .expect("load_tool_group result frame");
    assert!(loaded_result.contains("probe_deferred"));
}

#[tokio::test]
async fn calling_a_deferred_tool_before_loading_its_group_recovers_not_aborts() {
    // The model calls a deferred group's tool (probe_deferred) WITHOUT loading the group first —
    // rig's no-hook default would kill the turn with UnknownToolCall. The recovery hook must
    // instead feed corrective guidance back so the model loads the group and succeeds, all
    // within one turn.
    let (provider, config) = start_mock(vec![
        // Round 1: straight for the deferred tool — invalid, it isn't registered yet.
        sse(&[
            tool_call_chunk("probe_deferred", "call_1", "{}"),
            finish_chunk("tool_calls"),
        ]),
        // Round 2 (rig's retry after the hook's feedback): load the group.
        sse(&[
            tool_call_chunk("load_tool_group", "call_2", r#"{"group":"probing"}"#),
            finish_chunk("tool_calls"),
        ]),
        // Round 3: now the tool is registered and runs natively.
        sse(&[
            tool_call_chunk("probe_deferred", "call_3", "{}"),
            finish_chunk("tool_calls"),
        ]),
        sse(&[text_chunk("探测完成。"), finish_chunk("stop")]),
    ])
    .await;

    let executed = Arc::new(AtomicBool::new(false));
    let tools = ToolSet::new(vec![Box::new(ListNotes)]).with_deferred_groups(
        vec![ToolGroup {
            id: "probing".into(),
            summary: "Deferred probing tools.".into(),
            tools: vec![Box::new(DeferredProbe {
                executed: executed.clone(),
            })],
        }],
        ActivatedGroups::new(),
    );

    let mut history: Vec<Message> = Vec::new();
    let (sender, _receiver) = mpsc::channel(64);
    run_turn(
        &config,
        SYSTEM,
        None,
        tools,
        &mut history,
        Message::user("探测一下"),
        &sender,
        no_checkpoint(),
        &lexicon(),
    )
    .await
    .expect("the invalid-tool-call recovery keeps the turn alive to completion");

    // The turn survived and the deferred tool ultimately ran.
    assert!(
        executed.load(Ordering::SeqCst),
        "the deferred tool ran after the hook-driven recovery"
    );
    // Four provider requests: the invalid attempt, the hook-retry that loaded the group, the
    // valid call, and the final text — proving rig retried rather than aborting on request 1.
    assert_eq!(provider.requests().await.len(), 4);
}
