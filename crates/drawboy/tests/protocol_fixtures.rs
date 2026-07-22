//! Golden protocol fixtures: the executable form of docs/PROTOCOL.md.
//!
//! `frames.json` pins one exemplar of every frame kind; `turn.json` pins a full-turn frame
//! stream together with the `UiMessage` the equivalent stored transcript derives to — the
//! TypeScript side (`@coldsmirk/drawboy-core`) parses the same files and asserts its reducer
//! produces the identical message, so the two implementations cannot drift silently.
//!
//! Run with `UPDATE_PROTOCOL_FIXTURES=1` to rewrite the fixtures after a deliberate protocol
//! change; the default run verifies byte-stable agreement.

use std::path::PathBuf;

use drawboy::{
    AbortReason, CompactionMode, Frame, InteractionKind, Lexicon, Message, UsageSource,
    derive_ui_messages,
};
use rig::OneOrMany;
use rig::message::{
    AssistantContent, Reasoning, ToolCall, ToolFunction, ToolResult, ToolResultContent, UserContent,
};
use serde_json::{Value, json};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol/fixtures")
}

fn check_or_update(name: &str, value: &Value) {
    let path = fixtures_dir().join(name);
    let rendered = format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    if std::env::var("UPDATE_PROTOCOL_FIXTURES").is_ok() {
        std::fs::create_dir_all(fixtures_dir()).unwrap();
        std::fs::write(&path, rendered).unwrap();
        return;
    }
    let stored = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!("fixture {name} missing ({error}); run with UPDATE_PROTOCOL_FIXTURES=1 to create it")
    });
    let stored: Value = serde_json::from_str(&stored).expect("fixture parses");
    assert_eq!(
        &stored, value,
        "fixture {name} drifted from the implementation; if the protocol change is deliberate, \
         rerun with UPDATE_PROTOCOL_FIXTURES=1 and update PROTOCOL.md"
    );
}

// Ids are opaque strings on the wire; the kit mints UUID-formatted ones, which these exemplars
// mirror (the fixture bytes are unchanged from the uuid-typed era).
const SESSION: &str = "11111111-1111-1111-1111-111111111111";
const MESSAGE: &str = "22222222-2222-2222-2222-222222222222";
const INTERACTION: &str = "33333333-3333-3333-3333-333333333333";

/// One exemplar of every frame kind, in PROTOCOL.md §3 order.
fn every_frame() -> Vec<Frame> {
    vec![
        Frame::TurnStart {
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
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
        Frame::ToolInputAvailable {
            id: "call_1".into(),
            name: "get_note".into(),
            input: json!({ "id": 7 }),
        },
        Frame::ToolOutputAvailable {
            id: "call_1".into(),
            name: "get_note".into(),
            summary: "{\"id\":7}".into(),
        },
        Frame::ToolOutputError {
            id: "call_1".into(),
            name: "get_note".into(),
            summary: "{\"error\":\"no such note\"}".into(),
        },
        Frame::ToolOutputDenied {
            id: "call_2".into(),
            name: "save_note".into(),
            summary: "{\"error\":\"The user declined this operation.\",\"denied\":true}".into(),
        },
        Frame::InteractionRequest {
            id: INTERACTION.into(),
            tool_call_id: Some("call_2".into()),
            kind: InteractionKind::Approval,
            name: "save_note".into(),
            payload: json!({ "id": 7, "title": "Hello" }),
        },
        Frame::InteractionRequest {
            id: INTERACTION.into(),
            tool_call_id: Some("call_3".into()),
            kind: InteractionKind::Question,
            name: "ask_question".into(),
            payload: json!({ "questions": [{
                "question": "覆盖还是新建？",
                "options": [{ "label": "覆盖" }, { "label": "新建", "description": "保留原件" }],
                "multi_select": false,
            }] }),
        },
        Frame::InteractionResolved {
            id: INTERACTION.into(),
            tool_call_id: Some("call_2".into()),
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
        },
        Frame::CompactionEnd {
            mode: CompactionMode::Truncate,
            failed: true,
        },
        Frame::Data {
            data_type: "sources".into(),
            payload: json!([{ "title": "drawboy", "url": "https://example.com" }]),
        },
        Frame::Error {
            message: "the model call failed: 401 unauthorized".into(),
        },
        Frame::Abort {
            reason: AbortReason::Superseded,
        },
        Frame::Abort {
            reason: AbortReason::Stalled,
        },
        Frame::Abort {
            reason: AbortReason::ToolTimeout,
        },
        Frame::Abort {
            reason: AbortReason::AuditUnavailable,
        },
        Frame::Finish,
    ]
}

#[test]
fn every_frame_kind_is_pinned() {
    let frames = every_frame();
    let value = serde_json::to_value(&frames).unwrap();
    check_or_update("frames.json", &value);
    // And every pinned frame parses back — the deserialize side is part of the contract.
    let parsed: Vec<Frame> = serde_json::from_value(value).unwrap();
    assert_eq!(parsed, frames);
}

/// The full-turn transcript fixture: a realistic stream (reasoning → read tool → approval-gated
/// write tool → reply text) plus the `UiMessage` the equivalent stored history derives to. The
/// TypeScript reducer must produce the identical assistant message from the frames.
#[test]
fn full_turn_stream_agrees_with_the_derived_transcript() {
    let frames = vec![
        Frame::TurnStart {
            session_id: SESSION.into(),
            message_id: MESSAGE.into(),
        },
        Frame::StepStart,
        Frame::ReasoningStart { id: "b1".into() },
        Frame::ReasoningDelta {
            id: "b1".into(),
            delta: "check the note ".into(),
        },
        Frame::ReasoningDelta {
            id: "b1".into(),
            delta: "before changing it".into(),
        },
        Frame::ReasoningEnd { id: "b1".into() },
        Frame::ToolInputAvailable {
            id: "call_1".into(),
            name: "get_note".into(),
            input: json!({ "id": 7 }),
        },
        Frame::ToolOutputAvailable {
            id: "call_1".into(),
            name: "get_note".into(),
            summary: "{\"id\":7,\"title\":\"Old\"}".into(),
        },
        Frame::StepEnd,
        Frame::StepStart,
        Frame::ToolInputAvailable {
            id: "call_2".into(),
            name: "save_note".into(),
            input: json!({ "id": 7, "title": "Hello" }),
        },
        Frame::InteractionRequest {
            id: INTERACTION.into(),
            tool_call_id: Some("call_2".into()),
            kind: InteractionKind::Approval,
            name: "save_note".into(),
            payload: json!({ "id": 7, "title": "Hello" }),
        },
        Frame::InteractionResolved {
            id: INTERACTION.into(),
            tool_call_id: Some("call_2".into()),
        },
        Frame::ToolOutputAvailable {
            id: "call_2".into(),
            name: "save_note".into(),
            summary: "{\"ok\":true}".into(),
        },
        Frame::StepEnd,
        Frame::StepStart,
        Frame::TextStart { id: "b2".into() },
        Frame::TextDelta {
            id: "b2".into(),
            delta: "已把标题改成 ".into(),
        },
        Frame::TextDelta {
            id: "b2".into(),
            delta: "Hello。".into(),
        },
        Frame::TextEnd { id: "b2".into() },
        Frame::StepEnd,
        Frame::Usage {
            used: 2_400,
            max: 131_072,
            source: UsageSource::Reported,
        },
        Frame::Finish,
    ];

    // The equivalent stored transcript, message for message.
    let tool_call = |id: &str, name: &str, arguments: Value| {
        ToolCall::new(
            id.to_owned(),
            ToolFunction {
                name: name.to_owned(),
                arguments,
            },
        )
    };
    let tool_result = |id: &str, text: &str| Message::User {
        content: OneOrMany::one(UserContent::ToolResult(ToolResult {
            id: id.to_owned(),
            call_id: None,
            content: OneOrMany::one(ToolResultContent::text(text)),
        })),
    };
    let history = vec![
        Message::user("把 7 号笔记标题改成 Hello"),
        Message::Assistant {
            id: None,
            content: OneOrMany::many(vec![
                AssistantContent::Reasoning(Reasoning::new("check the note before changing it")),
                AssistantContent::ToolCall(tool_call("call_1", "get_note", json!({ "id": 7 }))),
            ])
            .unwrap(),
        },
        tool_result("call_1", "{\"id\":7,\"title\":\"Old\"}"),
        Message::Assistant {
            id: None,
            content: OneOrMany::one(AssistantContent::ToolCall(tool_call(
                "call_2",
                "save_note",
                json!({ "id": 7, "title": "Hello" }),
            ))),
        },
        tool_result("call_2", "{\"ok\":true}"),
        Message::assistant("已把标题改成 Hello。"),
    ];
    let derived = derive_ui_messages(&history, &Lexicon::default());
    assert_eq!(derived.len(), 2, "one user message, one assistant message");

    let fixture = json!({
        "frames": frames,
        "user_text": "把 7 号笔记标题改成 Hello",
        "ui_messages": derived,
    });
    check_or_update("turn.json", &fixture);
}
