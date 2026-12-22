//! `UiMessage` — the one message shape (PROTOCOL.md §6) — and its derivation from a stored
//! transcript.
//!
//! The session detail returns `UiMessage[]` and the client's stream reducer produces `UiMessage[]`:
//! one shape, two sources. The derivation here is the reducer's rules read backwards from the
//! transcript, and it holds by construction — every fact the live stream shows is a structured
//! fact of the transcript (a round is a step, a tool part's state is its result's recorded
//! outcome, an interruption's cause is stored on its round, a fold's seam position is stored on
//! its record). The golden fixtures record real turns and assert the two sources agree.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::compaction::FoldRecord;
use crate::frame::{CompactionMode, InteractionKind};
use crate::lexicon::Lexicon;
use crate::transcript::{
    AssistantContent, Entry, InterruptReason, RoundEnd, ToolOutcome, ToolResultEntry, UserContent,
};

/// Byte budget for a tool output's *display* summary. The model reads the full output; this
/// bounds only the human-facing copy (the live frame and the restored part both go through
/// [`clip_summary`]). A larger output is clipped structurally, so it stays valid JSON.
pub const SUMMARY_BUDGET: usize = 16 * 1024;

/// One display message (PROTOCOL.md §6).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum UiMessage {
    User {
        parts: Vec<UserPart>,
    },
    Assistant {
        parts: Vec<AssistantPart>,
    },
    /// A compaction seam: the older part of the conversation above it was folded into `memo`.
    Compaction {
        mode: CompactionMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memo: Option<String>,
    },
}

/// One part of a user message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserPart {
    Text {
        text: String,
    },
    /// A `data:` URL.
    Image {
        src: String,
    },
}

/// One part of an assistant message, in stream order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssistantPart {
    /// A provider-round boundary (renderers typically skip the first).
    StepStart,
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    Tool {
        tool_call_id: String,
        name: String,
        input: Value,
        state: ToolState,
        /// The kind of the first card the call showed the user (absent for a call that asked
        /// nothing).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asked: Option<InteractionKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        /// What the user said instead of approving ([`ToolState::OutputDenied`] alone).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        words: Option<String>,
    },
    /// A host extension part emitted by the tool call `tool_call_id`.
    Data {
        tool_call_id: String,
        data_type: String,
        payload: Value,
    },
    /// Why the reply stopped short: an interruption cause (PROTOCOL.md §3.1 abort reasons plus
    /// `client_gone`), or `length` / `content_filter` / `max_rounds`.
    Notice {
        code: String,
    },
    /// The provider request failed (`code` is a failure class; `message` is display-ready).
    Error {
        code: String,
        message: String,
    },
}

/// The tool part's state machine (PROTOCOL.md §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    /// The call's arguments are still streaming (live only).
    InputStreaming,
    /// The call is complete and executing (or about to).
    InputAvailable,
    /// An approval card is waiting on the user.
    ApprovalRequested,
    /// The card was approved; executing.
    ApprovalResponded,
    OutputAvailable,
    OutputError,
    OutputDenied,
    /// The call began and its end was never observed: its effect may or may not have happened.
    OutputUnknown,
    /// The turn ended before the call ran: it changed nothing.
    Interrupted,
}

impl ToolState {
    /// The terminal state a recorded outcome settles in.
    pub fn from_outcome(outcome: ToolOutcome) -> Self {
        match outcome {
            ToolOutcome::Succeeded => ToolState::OutputAvailable,
            ToolOutcome::Failed => ToolState::OutputError,
            ToolOutcome::Denied => ToolState::OutputDenied,
            ToolOutcome::Unknown => ToolState::OutputUnknown,
            ToolOutcome::NotExecuted => ToolState::Interrupted,
        }
    }
}

/// The display parts an interrupted or cut-short round ends with.
pub(crate) fn round_end_part(end: &RoundEnd, lexicon: &Lexicon) -> Option<AssistantPart> {
    match end {
        RoundEnd::Stop | RoundEnd::ToolUse => None,
        RoundEnd::Length => Some(AssistantPart::Notice {
            code: "length".into(),
        }),
        RoundEnd::ContentFilter => Some(AssistantPart::Notice {
            code: "content_filter".into(),
        }),
        RoundEnd::Interrupted {
            reason: InterruptReason::ProviderError { class },
        } => Some(AssistantPart::Error {
            code: class.code().into(),
            message: lexicon.failure_message(*class).to_owned(),
        }),
        RoundEnd::Interrupted { reason } => Some(AssistantPart::Notice {
            code: reason.code().into(),
        }),
    }
}

/// Derive the display view from a session's transcript and its fold records.
///
/// - A user entry is a user message; its images render as `data:` URLs.
/// - The rounds of one turn merge into one assistant message. A visible round opens with a step
///   boundary; its reasoning, text, and tool calls follow in stream order; each tool part
///   takes its state and summary from the call's recorded result, followed by the data parts the
///   call emitted. A call with no result yet is still running.
/// - A round that stopped short ends with its notice or error part.
/// - Each fold record renders as a compaction seam before the entry at its `at` position.
///
/// `entries` may be any window of the transcript that starts at a turn's user entry:
/// `first_position` is the absolute position of `entries[0]`, which places the seams (a fold
/// before the window is not part of it).
pub fn derive_ui_messages(
    entries: &[Entry],
    first_position: u32,
    folds: &[FoldRecord],
    lexicon: &Lexicon,
) -> Vec<UiMessage> {
    let results: std::collections::HashMap<&str, &ToolResultEntry> = entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::ToolResult(result) => Some((result.call_id.as_str(), result)),
            _ => None,
        })
        .collect();

    let mut messages: Vec<UiMessage> = Vec::new();
    let mut assistant: Vec<AssistantPart> = Vec::new();
    let flush = |assistant: &mut Vec<AssistantPart>, messages: &mut Vec<UiMessage>| {
        if !assistant.is_empty() {
            messages.push(UiMessage::Assistant {
                parts: std::mem::take(assistant),
            });
        }
    };
    let mut folds = folds
        .iter()
        .filter(|fold| fold.at >= first_position)
        .peekable();

    for (position, entry) in (first_position..).zip(entries) {
        while let Some(fold) = folds.next_if(|fold| fold.at <= position) {
            flush(&mut assistant, &mut messages);
            messages.push(seam(fold));
        }
        match entry {
            Entry::User(user) => {
                flush(&mut assistant, &mut messages);
                let parts = user
                    .content
                    .iter()
                    .map(|content| match content {
                        UserContent::Text { text } => UserPart::Text { text: text.clone() },
                        UserContent::Image { media_type, data } => UserPart::Image {
                            src: format!("data:{};base64,{data}", media_type.mime()),
                        },
                    })
                    .collect();
                messages.push(UiMessage::User { parts });
            }
            Entry::Assistant(round) => {
                if round.is_visible() {
                    assistant.push(AssistantPart::StepStart);
                }
                for content in &round.content {
                    match content {
                        AssistantContent::Reasoning(reasoning) => {
                            let text = reasoning.text.clone();
                            if !text.is_empty() {
                                assistant.push(AssistantPart::Reasoning { text });
                            }
                        }
                        AssistantContent::Text { text, .. } => {
                            assistant.push(AssistantPart::Text { text: text.clone() });
                        }
                        AssistantContent::ToolCall(call) => {
                            let result = results.get(call.call_id.as_str());
                            assistant.push(AssistantPart::Tool {
                                tool_call_id: call.call_id.clone(),
                                name: call.name.clone(),
                                input: call.input.clone(),
                                state: result.map_or(ToolState::InputAvailable, |result| {
                                    ToolState::from_outcome(result.outcome)
                                }),
                                asked: result.and_then(|result| asked(result)),
                                summary: result.map(|result| clip_summary(&result.output)),
                                words: result.and_then(|result| result.words.clone()),
                            });
                            for part in result.map(|result| result.data.as_slice()).unwrap_or(&[]) {
                                assistant.push(AssistantPart::Data {
                                    tool_call_id: call.call_id.clone(),
                                    data_type: part.data_type.clone(),
                                    payload: part.payload.clone(),
                                });
                            }
                        }
                    }
                }
                if let Some(part) = round_end_part(&round.end, lexicon) {
                    assistant.push(part);
                }
            }
            Entry::ToolResult(_) => {}
        }
    }
    flush(&mut assistant, &mut messages);
    for fold in folds {
        messages.push(seam(fold));
    }
    messages
}

/// What the call asked of the user. A denial answers an approval card by itself, so one recorded
/// before the kind was kept still says so.
fn asked(result: &ToolResultEntry) -> Option<InteractionKind> {
    result
        .asked
        .or_else(|| (result.outcome == ToolOutcome::Denied).then_some(InteractionKind::Approval))
}

fn seam(fold: &FoldRecord) -> UiMessage {
    UiMessage::Compaction {
        mode: fold.mode,
        memo: fold.memo.clone(),
    }
}

/// The display summary of a tool output: verbatim when it fits [`SUMMARY_BUDGET`], otherwise
/// clipped structurally — the largest pieces collapse to markers while the shape survives, so it
/// stays valid JSON. A bare string output is shown as its text.
pub fn clip_summary(output: &Value) -> String {
    let text = match output {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).expect("json values always serialize"),
    };
    if text.len() <= SUMMARY_BUDGET {
        return text;
    }
    match output {
        Value::String(text) => clip_string(text, SUMMARY_BUDGET),
        other => serde_json::to_string(&clip_json(other.clone(), SUMMARY_BUDGET))
            .expect("json values always serialize"),
    }
}

fn json_len(value: &Value) -> usize {
    serde_json::to_string(value)
        .expect("json values always serialize")
        .len()
}

/// Structurally clip a JSON value toward `budget` serialized bytes: a string collapses to a head
/// slice plus a marker; an array keeps as many head elements as fit plus a marker element; an
/// object keeps its keys, sharing the budget, and drops only trailing keys (with a marker key)
/// when the keys alone overflow. Adherence is approximate — "valid JSON, shape kept" is the
/// guarantee.
pub(crate) fn clip_json(value: Value, budget: usize) -> Value {
    if json_len(&value) <= budget {
        return value;
    }
    match value {
        Value::String(text) => Value::String(clip_string(&text, budget)),
        Value::Array(items) => {
            let total = items.len();
            let mut kept: Vec<Value> = Vec::new();
            let mut used = 2;
            for item in items {
                let remaining = budget.saturating_sub(used);
                let clipped = clip_json(item, remaining.max(64));
                let cost = json_len(&clipped) + 1;
                if used + cost > budget && !kept.is_empty() {
                    break;
                }
                used += cost;
                kept.push(clipped);
            }
            let dropped = total - kept.len();
            if dropped > 0 {
                kept.push(Value::String(format!("…[+{dropped} of {total} items]")));
            }
            Value::Array(kept)
        }
        Value::Object(map) => {
            let share = (budget / map.len().max(1)).max(128);
            let mut kept = serde_json::Map::new();
            let mut used = 2;
            let mut dropped = 0;
            for (key, child) in map {
                let remaining = budget.saturating_sub(used);
                if remaining <= key.len() + 48 && !kept.is_empty() {
                    dropped += 1;
                    continue;
                }
                let clipped = clip_json(child, share.min(remaining).max(64));
                used += key.len() + json_len(&clipped) + 4;
                kept.insert(key, clipped);
            }
            if dropped > 0 {
                kept.insert(
                    "…".to_owned(),
                    Value::String(format!("[+{dropped} keys clipped]")),
                );
            }
            Value::Object(kept)
        }
        scalar => scalar,
    }
}

/// Clip a string to a head slice of at most `budget` bytes (never splitting a code point), marking
/// the cut with the original character count. Measured in bytes — the unit of the budget — so a
/// CJK payload is not overshot threefold.
fn clip_string(text: &str, budget: usize) -> String {
    let total = text.chars().count();
    let mut end = budget.saturating_sub(32).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[clipped {total} chars]", &text[..end])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::failure::FailureClass;
    use crate::transcript::{
        AssistantEntry, DataPart, ImageType, Origin, ReasoningBlock, ToolCallBlock, UserEntry,
    };

    fn origin() -> Origin {
        Origin {
            provider: "deepseek".into(),
            model: "deepseek-v4-pro".into(),
            wire: None,
        }
    }

    fn round(content: Vec<AssistantContent>, end: RoundEnd) -> Entry {
        Entry::Assistant(AssistantEntry {
            origin: origin(),
            content,
            end,
            usage: None,
        })
    }

    fn tool_call(id: &str, name: &str) -> AssistantContent {
        AssistantContent::ToolCall(ToolCallBlock {
            call_id: id.into(),
            name: name.into(),
            input: json!({}),
            provider: None,
        })
    }

    fn result(id: &str, name: &str, outcome: ToolOutcome, output: Value) -> Entry {
        Entry::ToolResult(ToolResultEntry {
            call_id: id.into(),
            name: name.into(),
            mutating: false,
            asked: None,
            outcome,
            output,
            words: None,
            data: vec![],
        })
    }

    fn user(text: &str) -> Entry {
        Entry::User(UserEntry {
            message_id: "m".into(),
            content: vec![UserContent::Text { text: text.into() }],
        })
    }

    #[test]
    fn rounds_merge_into_one_message_with_exact_steps() {
        let entries = vec![
            user("有哪些笔记？"),
            round(
                vec![
                    AssistantContent::Reasoning(ReasoningBlock {
                        text: "look it up".into(),
                        ..ReasoningBlock::default()
                    }),
                    tool_call("c1", "list_notes"),
                    tool_call("c2", "note_stats"),
                ],
                RoundEnd::ToolUse,
            ),
            result(
                "c1",
                "list_notes",
                ToolOutcome::Succeeded,
                json!({"notes": []}),
            ),
            Entry::ToolResult(ToolResultEntry {
                call_id: "c2".into(),
                name: "note_stats".into(),
                mutating: false,
                asked: None,
                outcome: ToolOutcome::Succeeded,
                output: json!({"count": 0}),
                words: None,
                data: vec![DataPart {
                    data_type: "metrics".into(),
                    payload: json!({"n": 0}),
                }],
            }),
            round(
                vec![AssistantContent::Text {
                    native: None,
                    text: "没有笔记".into(),
                }],
                RoundEnd::Stop,
            ),
        ];
        let messages = derive_ui_messages(&entries, 0, &[], &Lexicon::default());
        assert_eq!(messages.len(), 2);
        let UiMessage::Assistant { parts } = &messages[1] else {
            panic!("expected an assistant message");
        };
        assert_eq!(
            parts,
            &vec![
                AssistantPart::StepStart,
                AssistantPart::Reasoning {
                    text: "look it up".into()
                },
                AssistantPart::Tool {
                    tool_call_id: "c1".into(),
                    name: "list_notes".into(),
                    input: json!({}),
                    state: ToolState::OutputAvailable,
                    asked: None,
                    summary: Some("{\"notes\":[]}".into()),
                    words: None,
                },
                AssistantPart::Tool {
                    tool_call_id: "c2".into(),
                    name: "note_stats".into(),
                    input: json!({}),
                    state: ToolState::OutputAvailable,
                    asked: None,
                    summary: Some("{\"count\":0}".into()),
                    words: None,
                },
                AssistantPart::Data {
                    tool_call_id: "c2".into(),
                    data_type: "metrics".into(),
                    payload: json!({"n": 0}),
                },
                AssistantPart::StepStart,
                AssistantPart::Text {
                    text: "没有笔记".into()
                },
            ]
        );
    }

    #[test]
    fn outcomes_and_interruptions_render_as_recorded() {
        let entries = vec![
            user("do it"),
            round(
                vec![
                    tool_call("c1", "save_note"),
                    tool_call("c2", "sync"),
                    tool_call("c3", "sync"),
                ],
                RoundEnd::ToolUse,
            ),
            result(
                "c1",
                "save_note",
                ToolOutcome::Denied,
                json!({"error": "declined"}),
            ),
            result(
                "c2",
                "sync",
                ToolOutcome::Unknown,
                json!({"error": "unknown"}),
            ),
            result(
                "c3",
                "sync",
                ToolOutcome::NotExecuted,
                json!({"error": "not run"}),
            ),
            round(
                vec![],
                RoundEnd::Interrupted {
                    reason: InterruptReason::ToolTimeout,
                },
            ),
        ];
        let messages = derive_ui_messages(&entries, 0, &[], &Lexicon::default());
        let UiMessage::Assistant { parts } = &messages[1] else {
            panic!("expected an assistant message");
        };
        let states: Vec<ToolState> = parts
            .iter()
            .filter_map(|part| match part {
                AssistantPart::Tool { state, .. } => Some(*state),
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            vec![
                ToolState::OutputDenied,
                ToolState::OutputUnknown,
                ToolState::Interrupted
            ]
        );
        assert_eq!(
            parts.last(),
            Some(&AssistantPart::Notice {
                code: "tool_timeout".into()
            })
        );
        // The empty interrupted round opens no step.
        assert_eq!(
            parts
                .iter()
                .filter(|part| **part == AssistantPart::StepStart)
                .count(),
            1
        );
    }

    #[test]
    fn a_call_says_what_it_asked_and_what_the_user_said_in_declining() {
        let declined = |asked, words: Option<&str>| {
            Entry::ToolResult(ToolResultEntry {
                call_id: "c1".into(),
                name: "save_note".into(),
                mutating: true,
                asked,
                outcome: ToolOutcome::Denied,
                output: json!({"error": "declined"}),
                words: words.map(str::to_owned),
                data: vec![],
            })
        };
        let part = |result: Entry| {
            let entries = [
                user("save it"),
                round(vec![tool_call("c1", "save_note")], RoundEnd::ToolUse),
                result,
            ];
            let messages = derive_ui_messages(&entries, 0, &[], &Lexicon::default());
            let UiMessage::Assistant { parts } = &messages[1] else {
                panic!("expected an assistant message");
            };
            match &parts[1] {
                AssistantPart::Tool { asked, words, .. } => (*asked, words.clone()),
                other => panic!("expected the call, got {other:?}"),
            }
        };
        assert_eq!(
            part(declined(Some(InteractionKind::Approval), Some("三天"))),
            (Some(InteractionKind::Approval), Some("三天".to_owned()))
        );
        // A denial recorded before the kind was kept still answers an approval.
        assert_eq!(
            part(declined(None, None)),
            (Some(InteractionKind::Approval), None)
        );
        assert_eq!(
            part(result("c1", "save_note", ToolOutcome::Succeeded, json!({}))),
            (None, None)
        );
    }

    #[test]
    fn a_failed_turn_without_output_renders_its_error() {
        let entries = vec![
            user("hi"),
            round(
                vec![],
                RoundEnd::Interrupted {
                    reason: InterruptReason::ProviderError {
                        class: FailureClass::RateLimited,
                    },
                },
            ),
        ];
        let lexicon = Lexicon::default();
        let messages = derive_ui_messages(&entries, 0, &[], &lexicon);
        assert_eq!(
            messages[1],
            UiMessage::Assistant {
                parts: vec![AssistantPart::Error {
                    code: "rate_limited".into(),
                    message: lexicon
                        .failure_message(FailureClass::RateLimited)
                        .to_owned(),
                }],
            }
        );
    }

    #[test]
    fn folds_render_as_seams_at_their_position() {
        let entries = vec![user("one"), round(vec![], RoundEnd::Stop), user("two")];
        let folds = vec![
            FoldRecord {
                at: 2,
                upto: 2,
                mode: CompactionMode::Summary,
                memo: Some("the first exchange".into()),
                ledger: vec![],
            },
            FoldRecord {
                at: 3,
                upto: 3,
                mode: CompactionMode::Truncate,
                memo: Some("the first exchange".into()),
                ledger: vec![],
            },
        ];
        let messages = derive_ui_messages(&entries, 0, &folds, &Lexicon::default());
        assert!(matches!(messages[0], UiMessage::User { .. }));
        assert_eq!(
            messages[1],
            UiMessage::Compaction {
                mode: CompactionMode::Summary,
                memo: Some("the first exchange".into())
            }
        );
        assert!(matches!(messages[2], UiMessage::User { .. }));
        assert!(matches!(
            messages[3],
            UiMessage::Compaction {
                mode: CompactionMode::Truncate,
                ..
            }
        ));
    }

    #[test]
    fn images_render_as_data_urls_and_running_calls_as_available() {
        let entries = vec![
            Entry::User(UserEntry {
                message_id: "m".into(),
                content: vec![UserContent::Image {
                    media_type: ImageType::Jpeg,
                    data: "abc".into(),
                }],
            }),
            round(vec![tool_call("c1", "slow")], RoundEnd::ToolUse),
        ];
        let messages = derive_ui_messages(&entries, 0, &[], &Lexicon::default());
        assert_eq!(
            messages[0],
            UiMessage::User {
                parts: vec![UserPart::Image {
                    src: "data:image/jpeg;base64,abc".into()
                }]
            }
        );
        let UiMessage::Assistant { parts } = &messages[1] else {
            panic!("expected an assistant message");
        };
        assert!(matches!(
            parts[1],
            AssistantPart::Tool {
                state: ToolState::InputAvailable,
                summary: None,
                ..
            }
        ));
    }

    #[test]
    fn serialization_uses_role_and_type_tags() {
        let value = serde_json::to_value(UiMessage::Assistant {
            parts: vec![
                AssistantPart::StepStart,
                AssistantPart::Notice {
                    code: "length".into(),
                },
            ],
        })
        .unwrap();
        assert_eq!(
            value,
            json!({"role": "assistant", "parts": [{"type": "step_start"}, {"type": "notice", "code": "length"}]})
        );
        assert_eq!(
            serde_json::to_value(UiMessage::Compaction {
                mode: CompactionMode::Truncate,
                memo: None
            })
            .unwrap(),
            json!({"role": "compaction", "mode": "truncate"})
        );
    }

    #[test]
    fn summaries_clip_structurally_and_by_bytes() {
        let small = json!({"ok": true});
        assert_eq!(clip_summary(&small), "{\"ok\":true}");
        let big = json!({ "rows": (0..5000).map(|index| json!({"id": index, "name": "x".repeat(20)})).collect::<Vec<_>>() });
        let clipped = clip_summary(&big);
        assert!(clipped.len() <= SUMMARY_BUDGET + 256);
        let reparsed: Value = serde_json::from_str(&clipped).unwrap();
        assert!(
            reparsed["rows"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .as_str()
                .unwrap()
                .contains("items")
        );
        let cjk = Value::String("你".repeat(20_000));
        let clipped = clip_summary(&cjk);
        assert!(clipped.len() <= SUMMARY_BUDGET);
        assert!(clipped.contains("clipped 20000 chars"));
    }
}
