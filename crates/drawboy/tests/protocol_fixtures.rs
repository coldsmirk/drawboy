//! Golden protocol fixtures: the executable form of docs/PROTOCOL.md.
//!
//! - `frames.json` pins one exemplar of every frame kind — the wire shape of each.
//! - `turns/*.json` are real turns, recorded end to end (rig's DeepSeek client over HTTP against
//!   the scripted mock provider): every frame the client saw, and the `UiMessage`s the turn's
//!   committed entries derive to. The TypeScript reducer (`@coldsmirk/drawboy-core`) replays
//!   the frames and must arrive at exactly those messages — one shape, two sources, pinned.
//!
//! Minted ids (call ids, interaction ids) are renamed in order of first appearance, so a
//! recording is byte-stable. Run with `UPDATE_PROTOCOL_FIXTURES=1` to rewrite the fixtures after a
//! deliberate protocol change; the default run verifies them.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::http::StatusCode;
use drawboy::mock::{
    ScriptedResponse, check_fixture, completion, finish_chunk_with_usage, reasoning_chunk, sse,
    start_mock, text_chunk, tool_call_parts,
};
use drawboy::{
    AbortReason, Answer, Approval, AskQuestion, AssistantContent, AssistantEntry, CommitFailure,
    CompactionMode, Entry, FailureClass, FinishReason, Frame, History, Interaction,
    InteractionAnswer, JournalOutcome, ModelSettings, Origin, Question, QuestionAnswer,
    QuestionOption, RoundEnd, ShownImage, Tool, ToolContext, ToolEffect, ToolError, ToolImage,
    ToolOutput, ToolSet, TurnErrorCode, TurnJournal, UiMessage, UsageSource, UserContent,
    UserEntry, Verdict,
};
use serde_json::{Value, json};

use common::{GetNote, MESSAGE, SESSION, SaveNote, Script, drive, note_tools};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol/fixtures")
}

fn check_or_update(name: &str, value: &Value) {
    check_fixture(&fixtures_dir().join(name), value);
}

/// An image a tool drew.
fn drawn() -> ToolImage {
    ToolImage::new(b"\x89PNG\r\n\x1a\n").unwrap()
}

/// One exemplar of every frame kind, in PROTOCOL.md §3 order.
fn every_frame() -> Vec<Frame> {
    let call = |id: &str| id.to_owned();
    let approval = Interaction::approval("interaction_1", json!({ "id": 7, "title": "Hello" }));
    let questions = Interaction::question(
        "interaction_2",
        vec![
            Question::new("q1", "覆盖还是新建？")
                .option(QuestionOption::new("覆盖").with_id("o1"))
                .option(
                    QuestionOption::new("新建")
                        .with_id("o2")
                        .with_description("保留原件"),
                ),
        ],
    );
    vec![
        Frame::TurnStart {
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
            position: 12,
        },
        Frame::StepStart,
        Frame::StepEnd,
        Frame::TextStart { id: "b1".into() },
        Frame::TextDelta {
            id: "b1".into(),
            delta: "你好".into(),
        },
        Frame::TextEnd { id: "b1".into() },
        Frame::ReasoningStart { id: "b2".into() },
        Frame::ReasoningDelta {
            id: "b2".into(),
            delta: "thinking".into(),
        },
        Frame::ReasoningEnd { id: "b2".into() },
        Frame::ToolInputStart {
            tool_call_id: call("call_1"),
            name: "get_note".into(),
        },
        Frame::ToolInputDelta {
            tool_call_id: call("call_1"),
            delta: "{\"id\":".into(),
        },
        Frame::ToolInputAvailable {
            tool_call_id: call("call_1"),
            name: "get_note".into(),
            input: json!({ "id": 7 }),
        },
        Frame::ToolOutputAvailable {
            tool_call_id: call("call_1"),
            name: "get_note".into(),
            output: json!({ "id": 7 }),
            clipped: false,
            images: vec![],
        },
        Frame::ToolOutputAvailable {
            tool_call_id: call("call_1"),
            name: "get_note".into(),
            output: json!({ "pages": 1 }),
            clipped: false,
            images: vec![ShownImage::from(&drawn())],
        },
        Frame::ToolOutputAvailable {
            tool_call_id: call("call_1"),
            name: "get_note".into(),
            output: json!({ "text": "Once upon a" }),
            clipped: true,
            images: vec![],
        },
        Frame::ToolOutputError {
            tool_call_id: call("call_1"),
            name: "get_note".into(),
            error: json!("no such note"),
            clipped: false,
        },
        Frame::ToolOutputUnknown {
            tool_call_id: call("call_2"),
            name: "save_note".into(),
            error: Some(json!({ "message": "the save timed out" })),
            clipped: false,
        },
        Frame::ToolOutputUnknown {
            tool_call_id: call("call_2"),
            name: "save_note".into(),
            error: None,
            clipped: false,
        },
        Frame::ToolOutputDenied {
            tool_call_id: call("call_2"),
            name: "save_note".into(),
        },
        Frame::ToolNotExecuted {
            tool_call_id: call("call_2"),
            name: "save_note".into(),
        },
        Frame::InteractionRequest {
            tool_call_id: call("call_2"),
            name: "save_note".into(),
            interaction: approval,
        },
        Frame::InteractionRequest {
            tool_call_id: call("call_3"),
            name: "ask_question".into(),
            interaction: questions,
        },
        Frame::InteractionResolved {
            tool_call_id: call("call_2"),
            interaction_id: "interaction_1".into(),
            answer: InteractionAnswer::Approval(Verdict::Approved),
        },
        Frame::InteractionResolved {
            tool_call_id: call("call_2"),
            interaction_id: "interaction_1".into(),
            answer: InteractionAnswer::Approval(Verdict::Denied {
                reason: Some("标题用中文".into()),
            }),
        },
        Frame::InteractionResolved {
            tool_call_id: call("call_3"),
            interaction_id: "interaction_2".into(),
            answer: InteractionAnswer::Question(QuestionAnswer {
                answers: vec![
                    Answer::new("q1")
                        .with_selected(["o2"])
                        .with_text("叫 Hello 2"),
                ],
            }),
        },
        Frame::Data {
            tool_call_id: "call_1".into(),
            data_type: "note.preview".into(),
            payload: json!({ "id": 7, "title": "Old" }),
        },
        Frame::Usage {
            used: 2_400,
            max: 131_072,
            source: UsageSource::Reported,
        },
        Frame::Usage {
            used: 900,
            max: 131_072,
            source: UsageSource::Estimated,
        },
        Frame::CompactionStart,
        Frame::CompactionEnd {
            mode: CompactionMode::Summary,
            failed: false,
            memo: Some("The user renames notes.".into()),
        },
        Frame::CompactionEnd {
            mode: CompactionMode::Truncate,
            failed: false,
            memo: None,
        },
        Frame::CompactionEnd {
            mode: CompactionMode::Summary,
            failed: true,
            memo: None,
        },
        Frame::Retry {
            attempt: 1,
            max_attempts: 3,
            delay_ms: 2_000,
            code: FailureClass::Overloaded,
        },
        Frame::Error {
            code: TurnErrorCode::Provider(FailureClass::Authentication),
            message: FailureClass::Authentication.message().into(),
        },
        Frame::Error {
            code: TurnErrorCode::Commit(CommitFailure::Pending),
            message: TurnErrorCode::Commit(CommitFailure::Pending)
                .message()
                .into(),
        },
        Frame::Error {
            code: TurnErrorCode::Commit(CommitFailure::Failed),
            message: TurnErrorCode::Commit(CommitFailure::Failed)
                .message()
                .into(),
        },
        Frame::Abort {
            reason: AbortReason::Cancelled,
        },
        Frame::Abort {
            reason: AbortReason::Superseded,
        },
        Frame::Abort {
            reason: AbortReason::ToolTimeout,
        },
        Frame::Abort {
            reason: AbortReason::AuditUnavailable,
        },
        Frame::Abort {
            reason: AbortReason::Shutdown,
        },
        Frame::Abort {
            reason: AbortReason::Internal,
        },
        Frame::Finish {
            reason: FinishReason::Stop,
        },
        Frame::Finish {
            reason: FinishReason::MaxRounds,
        },
    ]
}

#[test]
fn every_frame_kind_is_pinned() {
    let frames = every_frame();
    let value = serde_json::to_value(&frames).unwrap();
    check_or_update("frames.json", &value);
    // Every pinned frame parses back — the deserializing side is part of the contract.
    let parsed: Vec<Frame> = serde_json::from_value(value).unwrap();
    assert_eq!(parsed, frames);
}

/// A recorded turn, its minted ids renamed in order of first appearance.
fn recording(frames: &[Frame], messages: &[UiMessage]) -> Value {
    let mut renames: Vec<(String, String)> = Vec::new();
    for frame in frames {
        let (id, prefix) = match frame {
            Frame::ToolInputStart { tool_call_id, .. }
            | Frame::ToolInputAvailable { tool_call_id, .. } => (tool_call_id.as_str(), "call"),
            Frame::InteractionRequest { interaction, .. } => (interaction.id(), "interaction"),
            _ => continue,
        };
        if !renames.iter().any(|(from, _)| from == id) {
            let ordinal = renames
                .iter()
                .filter(|(_, to)| to.starts_with(prefix))
                .count()
                + 1;
            renames.push((id.to_owned(), format!("{prefix}_{ordinal}")));
        }
    }
    let mut value = json!({ "frames": frames, "messages": messages });
    rename(&mut value, &renames);
    value
}

fn rename(value: &mut Value, renames: &[(String, String)]) {
    match value {
        Value::String(text) => {
            if let Some((_, to)) = renames.iter().find(|(from, _)| from == text) {
                *text = to.clone();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| rename(item, renames)),
        Value::Object(fields) => fields.values_mut().for_each(|item| rename(item, renames)),
        _ => {}
    }
}

async fn record(name: &str, responses: Vec<ScriptedResponse>, script: Script) {
    let (_provider, config) = start_mock(responses).await;
    let run = drive(&config, script).await;
    check_or_update(
        &format!("turns/{name}.json"),
        &recording(&run.frames, &run.messages()),
    );
}

#[tokio::test]
async fn a_read_then_an_approved_write() {
    record(
        "tool_rounds",
        vec![
            sse(&[
                reasoning_chunk("Check the note "),
                reasoning_chunk("before changing it."),
                tool_call_parts(0, Some("call_r"), Some("get_note"), "{\"id\":"),
                tool_call_parts(0, None, None, "7}"),
                finish_chunk_with_usage("tool_calls", 1_200, 30),
            ]),
            sse(&[
                tool_call_parts(
                    0,
                    Some("call_w"),
                    Some("save_note"),
                    "{\"id\":7,\"title\":\"Hello\"}",
                ),
                finish_chunk_with_usage("tool_calls", 1_400, 20),
            ]),
            sse(&[
                text_chunk("Renamed note 7 "),
                text_chunk("to **Hello**."),
                finish_chunk_with_usage("stop", 1_500, 12),
            ]),
        ],
        Script {
            tools: note_tools(),
            answers: vec![InteractionAnswer::Approval(Verdict::Approved)],
            ..Script::default()
        },
    )
    .await;
}

#[tokio::test]
async fn a_denied_write() {
    record(
        "denied",
        vec![
            sse(&[
                tool_call_parts(
                    0,
                    Some("call_w"),
                    Some("save_note"),
                    "{\"id\":7,\"title\":\"Hello\"}",
                ),
                finish_chunk_with_usage("tool_calls", 900, 20),
            ]),
            sse(&[
                text_chunk("Understood — I left the note unchanged."),
                finish_chunk_with_usage("stop", 1_000, 10),
            ]),
        ],
        Script {
            tools: note_tools(),
            answers: vec![InteractionAnswer::Approval(Verdict::Denied {
                reason: None,
            })],
            ..Script::default()
        },
    )
    .await;
}

#[tokio::test]
async fn a_write_declined_for_a_reason_is_asked_anew() {
    let save = |call: &'static str, title: &str| {
        let arguments = json!({ "id": 7, "title": title }).to_string();
        sse(&[
            tool_call_parts(0, Some(call), Some("save_note"), &arguments),
            finish_chunk_with_usage("tool_calls", 900, 20),
        ])
    };
    record(
        "denied_with_reason",
        vec![
            save("call_w", "Hello"),
            save("call_x", "你好"),
            sse(&[
                text_chunk("Renamed note 7 to 你好."),
                finish_chunk_with_usage("stop", 1_100, 10),
            ]),
        ],
        Script {
            tools: note_tools(),
            answers: vec![
                InteractionAnswer::Approval(Verdict::Denied {
                    reason: Some("标题用中文".into()),
                }),
                InteractionAnswer::Approval(Verdict::Approved),
            ],
            ..Script::default()
        },
    )
    .await;
}

/// A tool that ends as it is told.
struct Ends {
    name: &'static str,
    effect: ToolEffect,
    end: fn() -> Result<ToolOutput, ToolError>,
}

#[async_trait]
impl Tool for Ends {
    fn name(&self) -> &str {
        self.name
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
        (self.end)()
    }
}

/// A tool set whose changes run unasked.
fn unasked() -> ToolSet {
    ToolSet::new().approval(|_| Approval::NotRequired)
}

/// Every end a tool gives, one call after another: what each view is given of it, and what its
/// tool gives the view in its place.
#[tokio::test]
async fn every_end_a_tool_gives() {
    use ToolEffect::{Mutating, ReadOnly};
    type End = fn() -> Result<ToolOutput, ToolError>;
    let ends: [(&'static str, ToolEffect, End); 9] = [
        ("list_notes", ReadOnly, || {
            let notes: Vec<Value> = (1..=3).map(|id| json!({ "id": id })).collect();
            Ok(ToolOutput::new(json!({ "notes": notes })).with_display(json!({ "count": 3 })))
        }),
        ("count_visit", Mutating, || {
            Ok(ToolOutput::new(json!({ "visits": 12 })).with_display(Value::Null))
        }),
        ("check_links", ReadOnly, || {
            Ok(json!({ "error": "the word a broken link was found by", "broken": 1 }).into())
        }),
        ("read_archive", ReadOnly, || {
            let lines: Vec<Value> = (1..=400)
                .map(|line| json!({ "line": line, "text": "One more line of the old notes." }))
                .collect();
            Ok(json!({ "total": 400, "lines": lines }).into())
        }),
        ("draw_note", ReadOnly, || {
            Ok(ToolOutput::new(json!({ "pages": 1 })).with_image(drawn()))
        }),
        ("find_note", ReadOnly, || Err("no such note".into())),
        ("open_note", ReadOnly, || {
            Err(
                ToolError::failed(json!({ "message": "locked", "by": "u-17" }))
                    .with_display(json!({ "message": "locked" })),
            )
        }),
        ("publish_note", Mutating, || {
            Err(ToolError::unknown("the site did not answer in time"))
        }),
        ("mail_note", Mutating, || {
            Err(ToolError::unknown("the mail server hung up").with_display(Value::Null))
        }),
    ];
    let mut round: Vec<Value> = (0u32..)
        .zip(&ends)
        .map(|(index, (name, _, _))| {
            tool_call_parts(index, Some(&format!("call_p{index}")), Some(name), "{}")
        })
        .collect();
    round.push(finish_chunk_with_usage("tool_calls", 1_200, 60));
    let tools = ends
        .into_iter()
        .fold(unasked(), |tools, (name, effect, end)| {
            tools.tool(Ends { name, effect, end })
        });
    record(
        "tool_ends",
        vec![
            sse(&round),
            sse(&[
                text_chunk("Two of these may not have happened."),
                finish_chunk_with_usage("stop", 1_500, 12),
            ]),
        ],
        Script {
            tools,
            ..Script::default()
        },
    )
    .await;
}

#[tokio::test]
async fn questions_answered_by_an_option_and_by_a_text() {
    record(
        "questions",
        vec![
            sse(&[
                tool_call_parts(
                    0,
                    Some("call_q"),
                    Some(AskQuestion::NAME),
                    r#"{"questions":[{"question":"覆盖还是新建？","options":["覆盖",{"label":"新建","description":"保留原件"}]},{"question":"新笔记叫什么？"}]}"#,
                ),
                finish_chunk_with_usage("tool_calls", 900, 40),
            ]),
            sse(&[
                text_chunk("好的，新建一篇。"),
                finish_chunk_with_usage("stop", 1_000, 10),
            ]),
        ],
        Script {
            tools: ToolSet::new().tool(AskQuestion),
            answers: vec![InteractionAnswer::Question(QuestionAnswer {
                answers: vec![
                    Answer::new("q1").with_selected(["o2"]),
                    Answer::new("q2").with_text("周会纪要"),
                ],
            })],
            ..Script::default()
        },
    )
    .await;
}

/// The card shows, and the tool runs with, what the model's input became: trimmed by the tool,
/// repaired by the schema.
#[tokio::test]
async fn an_approval_of_an_input_that_is_not_the_models() {
    record(
        "prepared_input",
        vec![
            sse(&[
                tool_call_parts(
                    0,
                    Some("call_w"),
                    Some("save_note"),
                    r#"{"id":"7","title":"  Hello "}"#,
                ),
                finish_chunk_with_usage("tool_calls", 900, 20),
            ]),
            sse(&[
                text_chunk("Renamed."),
                finish_chunk_with_usage("stop", 1_000, 10),
            ]),
        ],
        Script {
            tools: note_tools(),
            answers: vec![InteractionAnswer::Approval(Verdict::Approved)],
            ..Script::default()
        },
    )
    .await;
}

/// A journal that refuses its `refuse_at`-th checkpoint.
struct RefusingJournal {
    refuse_at: usize,
    count: AtomicUsize,
}

#[async_trait]
impl TurnJournal for RefusingJournal {
    async fn checkpoint(&self, _entries: &[Entry]) -> JournalOutcome {
        if self.count.fetch_add(1, Ordering::SeqCst) + 1 == self.refuse_at {
            JournalOutcome::Unavailable
        } else {
            JournalOutcome::Recorded
        }
    }

    async fn renew_lease(&self) -> JournalOutcome {
        JournalOutcome::Recorded
    }

    async fn parked(&self, _interaction: Option<&Interaction>) -> JournalOutcome {
        JournalOutcome::Recorded
    }
}

#[tokio::test]
async fn a_write_whose_intent_cannot_be_recorded() {
    record(
        "audit_unavailable",
        vec![sse(&[
            text_chunk("Saving it now."),
            tool_call_parts(
                0,
                Some("call_w"),
                Some("save_note"),
                "{\"id\":7,\"title\":\"Hello\"}",
            ),
            finish_chunk_with_usage("tool_calls", 900, 20),
        ])],
        Script {
            tools: unasked().tool(GetNote).tool(SaveNote),
            // 1: the user message; 2: the write's intent.
            journal: Arc::new(RefusingJournal {
                refuse_at: 2,
                count: AtomicUsize::new(0),
            }),
            ..Script::default()
        },
    )
    .await;
}

#[tokio::test]
async fn a_stream_cut_short() {
    // Text, then the connection ends without the terminal record.
    let cut = format!("data: {}\n\n", text_chunk("The note is called"));
    record(
        "truncated",
        vec![ScriptedResponse::Sse(cut)],
        Script::default(),
    )
    .await;
}

#[tokio::test]
async fn a_rejected_credential() {
    record(
        "provider_error",
        vec![ScriptedResponse::error(
            StatusCode::UNAUTHORIZED,
            json!({ "error": { "message": "Authentication Fails", "type": "authentication_error" } }),
        )],
        Script::default(),
    )
    .await;
}

#[tokio::test]
async fn a_fold_before_the_request() {
    let origin = Origin {
        provider: "deepseek".into(),
        model: drawboy::mock::MOCK_MODEL.into(),
        wire: None,
    };
    let tail: Vec<Entry> = (0..6)
        .flat_map(|index| {
            [
                Entry::User(UserEntry {
                    message_id: format!("h{index}"),
                    content: vec![UserContent::Text {
                        text: "x".repeat(20_000),
                    }],
                }),
                Entry::Assistant(AssistantEntry {
                    origin: origin.clone(),
                    content: vec![AssistantContent::text("y".repeat(20_000))],
                    end: RoundEnd::Stop,
                    usage: None,
                }),
            ]
        })
        .collect();
    let mut policy = Script::default().policy;
    policy.compaction.keep_recent_tokens = 4_000;
    // A 40k-token budget for a 60k-token history: the fold comes before the first request.
    policy.compaction.reserve_tokens = 1_000;
    let (_provider, config) = start_mock(vec![
        completion("The user has been renaming notes; nothing is pending."),
        sse(&[
            text_chunk("Done."),
            finish_chunk_with_usage("stop", 9_000, 3),
        ]),
    ])
    .await;
    let config = config.with_settings(ModelSettings {
        context_window: Some(40_000),
        ..ModelSettings::default()
    });
    let run = drive(
        &config,
        Script {
            history: History {
                fold: None,
                length: u32::try_from(tail.len()).unwrap(),
                tail,
                occupancy: None,
            },
            policy,
            ..Script::default()
        },
    )
    .await;
    assert_eq!(run.outcome.folds.len(), 1);
    check_or_update(
        "turns/compaction.json",
        &recording(&run.frames, &run.messages()),
    );
}
