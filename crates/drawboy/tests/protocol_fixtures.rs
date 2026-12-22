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
    AbortReason, AssistantContent, AssistantEntry, CompactionMode, Entry, FailureClass,
    FinishReason, Frame, History, InteractionAnswer, InteractionKind, JournalOutcome,
    ModelSettings, Origin, ParkedInteraction, RoundEnd, ToolSet, TurnJournal, UiMessage,
    UsageSource, UserContent, UserEntry, Verdict,
};
use serde_json::{Value, json};

use common::{GetNote, MESSAGE, SESSION, SaveNote, Script, drive, note_tools};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol/fixtures")
}

fn check_or_update(name: &str, value: &Value) {
    check_fixture(&fixtures_dir().join(name), value);
}

/// One exemplar of every frame kind, in PROTOCOL.md §3 order.
fn every_frame() -> Vec<Frame> {
    let summary = |text: &str| text.to_owned();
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
            id: "call_1".into(),
            name: "get_note".into(),
        },
        Frame::ToolInputDelta {
            id: "call_1".into(),
            delta: "{\"id\":".into(),
        },
        Frame::ToolInputAvailable {
            id: "call_1".into(),
            name: "get_note".into(),
            input: json!({ "id": 7 }),
        },
        Frame::ToolOutputAvailable {
            id: "call_1".into(),
            name: "get_note".into(),
            summary: summary("{\"id\":7}"),
        },
        Frame::ToolOutputError {
            id: "call_1".into(),
            name: "get_note".into(),
            summary: summary("{\"error\":\"no such note\"}"),
        },
        Frame::ToolOutputDenied {
            id: "call_2".into(),
            name: "save_note".into(),
            summary: summary("{\"error\":\"The user declined this operation.\"}"),
            words: None,
        },
        Frame::ToolOutputDenied {
            id: "call_2".into(),
            name: "save_note".into(),
            summary: summary("{\"error\":\"declined\",\"user_said\":\"标题用中文\"}"),
            words: Some("标题用中文".into()),
        },
        Frame::ToolOutputUnknown {
            id: "call_2".into(),
            name: "save_note".into(),
            summary: summary("{\"error\":\"its effect may or may not have happened\"}"),
        },
        Frame::ToolOutputInterrupted {
            id: "call_2".into(),
            name: "save_note".into(),
            summary: summary("{\"error\":\"the turn ended before this call ran\"}"),
        },
        Frame::InteractionRequest {
            id: "interaction_1".into(),
            tool_call_id: "call_2".into(),
            kind: InteractionKind::Approval,
            name: "save_note".into(),
            payload: json!({ "id": 7, "title": "Hello" }),
        },
        Frame::InteractionRequest {
            id: "interaction_2".into(),
            tool_call_id: "call_3".into(),
            kind: InteractionKind::Question,
            name: "ask_question".into(),
            payload: json!({ "questions": [{
                "question": "覆盖还是新建？",
                "options": [{ "label": "覆盖" }, { "label": "新建", "description": "保留原件" }],
                "multi_select": false,
            }] }),
        },
        Frame::InteractionResolved {
            id: "interaction_1".into(),
            tool_call_id: "call_2".into(),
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
            code: "authentication".into(),
            message: "The model provider rejected the credentials.".into(),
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
            Frame::ToolInputStart { id, .. } | Frame::ToolInputAvailable { id, .. } => (id, "call"),
            Frame::InteractionRequest { id, .. } => (id, "interaction"),
            _ => continue,
        };
        if !renames.iter().any(|(from, _)| from == id) {
            let ordinal = renames
                .iter()
                .filter(|(_, to)| to.starts_with(prefix))
                .count()
                + 1;
            renames.push((id.clone(), format!("{prefix}_{ordinal}")));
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
            answers: vec![InteractionAnswer::Approval(Verdict::Denied { words: None })],
            ..Script::default()
        },
    )
    .await;
}

#[tokio::test]
async fn a_write_declined_in_words_is_asked_anew() {
    let save = |call: &'static str, title: &str| {
        let arguments = json!({ "id": 7, "title": title }).to_string();
        sse(&[
            tool_call_parts(0, Some(call), Some("save_note"), &arguments),
            finish_chunk_with_usage("tool_calls", 900, 20),
        ])
    };
    record(
        "denied_with_words",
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
                    words: Some("标题用中文".into()),
                }),
                InteractionAnswer::Approval(Verdict::Approved),
            ],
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

    async fn parked(&self, _interaction: Option<&ParkedInteraction>) -> JournalOutcome {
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
            tools: ToolSet::new().tool(GetNote).tool(SaveNote),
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
