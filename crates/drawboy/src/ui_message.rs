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

use crate::clip::clip_for_view;
use crate::compaction::FoldRecord;
use crate::frame::{CompactionMode, Frame, TurnErrorCode};
use crate::interact::Interaction;
use crate::transcript::{
    AssistantContent, Entry, ImageType, InterruptReason, RoundEnd, ToolCallBlock, ToolImage,
    ToolOutcome, ToolResultEntry, UserContent,
};

/// One display message (PROTOCOL.md §6).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
#[non_exhaustive]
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
#[non_exhaustive]
pub enum UserPart {
    Text {
        text: String,
    },
    /// A `data:` URL.
    Image {
        src: String,
    },
}

/// An image as a view draws it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ShownImage {
    /// A `data:` URL.
    pub src: String,
}

impl From<&ToolImage> for ShownImage {
    fn from(image: &ToolImage) -> Self {
        Self {
            src: data_url(image.media_type(), image.data()),
        }
    }
}

/// The `data:` URL that draws an image of the record.
fn data_url(media_type: ImageType, data: &str) -> String {
    format!("data:{};base64,{data}", media_type.mime())
}

/// One part of an assistant message, in stream order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AssistantPart {
    /// A provider-round boundary (renderers typically skip the first).
    StepStart,
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    Tool(ToolPart),
    /// A host extension part emitted by the tool call `tool_call_id`.
    Data {
        tool_call_id: String,
        data_type: String,
        payload: Value,
    },
    /// Why the reply stopped short.
    Notice {
        code: NoticeCode,
    },
    /// The turn failed. The view says it by its `code`; `message` is English, for whoever
    /// diagnoses.
    Error {
        code: TurnErrorCode,
        message: String,
    },
}

/// One tool call as a view draws it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ToolPart {
    pub tool_call_id: String,
    pub name: String,
    /// The model's input — or, once the call has shown an approval, the input that was approved.
    pub input: Value,
    /// The cards the call showed the user, in the order it showed them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interactions: Vec<Interaction>,
    #[serde(flatten)]
    pub state: ToolState,
}

/// Why a reply stopped short (PROTOCOL.md §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum NoticeCode {
    /// The client's stream went away mid-turn.
    ClientGone,
    /// The user cancelled the turn.
    Cancelled,
    /// Another turn claimed the session after missed lease renewals.
    Superseded,
    /// A tool overran its runtime budget.
    ToolTimeout,
    /// A durable checkpoint could not be written; the turn stopped before its next side effect.
    AuditUnavailable,
    /// The turn reached its tool-round limit.
    MaxRounds,
    /// The server began shutting down.
    Shutdown,
    /// The turn failed unexpectedly inside the server.
    Internal,
    /// The reply reached the output token limit.
    Length,
    /// The provider's content filter stopped the reply.
    ContentFilter,
}

/// Where a tool call stands, with what its view shows of its end (PROTOCOL.md §4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ToolState {
    /// The call's arguments are still streaming (live only).
    InputStreaming,
    /// The call is complete and executing (or about to).
    InputAvailable,
    /// An approval card is waiting on the user.
    ApprovalRequested,
    /// The card was approved; executing.
    ApprovalResponded,
    /// The tool succeeded.
    OutputAvailable {
        output: Value,
        /// Whether `output` was cut to what a view is given.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipped: bool,
        /// The images the tool gave beside its output, whole.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ShownImage>,
    },
    /// The tool failed, or its input was refused before it ran.
    OutputError {
        error: Value,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipped: bool,
    },
    /// The call may have taken effect: its tool says so, with an `error`, or its end was never
    /// observed, with none.
    OutputUnknown {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::json::present"
        )]
        error: Option<Value>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipped: bool,
    },
    /// The user denied the call: it never ran.
    OutputDenied,
    /// The turn ended before the call ran: it changed nothing.
    NotExecuted,
}

/// What a view is given of a call's end — its tool's `display`, else the output or the error
/// itself — cut to size, and whether it was cut. `None` where only drawboy speaks of it: what the
/// model reads of a call that was denied, never ran, or ended unseen is the model's alone.
fn shown(result: &ToolResultEntry) -> (Option<Value>, bool) {
    let own = match result.outcome {
        ToolOutcome::Succeeded => Some(&result.output),
        ToolOutcome::Failed | ToolOutcome::Unknown => result.output.get("error"),
        ToolOutcome::Denied | ToolOutcome::NotExecuted => return (None, false),
    };
    match result.display.as_ref().or(own).map(clip_for_view) {
        Some((value, clipped)) => (Some(value), clipped),
        None => (None, false),
    }
}

impl ToolState {
    /// The state a recorded result settles its call in.
    pub(crate) fn settled(result: &ToolResultEntry) -> Self {
        let (value, clipped) = shown(result);
        match result.outcome {
            ToolOutcome::Succeeded => ToolState::OutputAvailable {
                output: value.unwrap_or_default(),
                clipped,
                images: result.images.iter().map(ShownImage::from).collect(),
            },
            ToolOutcome::Failed => ToolState::OutputError {
                error: value.unwrap_or_default(),
                clipped,
            },
            ToolOutcome::Unknown => ToolState::OutputUnknown {
                error: value,
                clipped,
            },
            ToolOutcome::Denied => ToolState::OutputDenied,
            ToolOutcome::NotExecuted => ToolState::NotExecuted,
        }
    }

    /// The frame that tells a client the call came to this state, so that the stream ends a call as
    /// the record shows it. A call still open has none.
    pub(crate) fn settling_frame(self, tool_call_id: String, name: String) -> Option<Frame> {
        Some(match self {
            ToolState::InputStreaming
            | ToolState::InputAvailable
            | ToolState::ApprovalRequested
            | ToolState::ApprovalResponded => return None,
            ToolState::OutputAvailable {
                output,
                clipped,
                images,
            } => Frame::ToolOutputAvailable {
                tool_call_id,
                name,
                output,
                clipped,
                images,
            },
            ToolState::OutputError { error, clipped } => Frame::ToolOutputError {
                tool_call_id,
                name,
                error,
                clipped,
            },
            ToolState::OutputUnknown { error, clipped } => Frame::ToolOutputUnknown {
                tool_call_id,
                name,
                error,
                clipped,
            },
            ToolState::OutputDenied => Frame::ToolOutputDenied { tool_call_id, name },
            ToolState::NotExecuted => Frame::ToolNotExecuted { tool_call_id, name },
        })
    }
}

/// The part a round that was cut short ends with.
fn round_end_part(end: &RoundEnd) -> Option<AssistantPart> {
    let code = match end {
        RoundEnd::Stop | RoundEnd::ToolUse => return None,
        RoundEnd::Length => NoticeCode::Length,
        RoundEnd::ContentFilter => NoticeCode::ContentFilter,
        RoundEnd::Interrupted { reason } => match reason {
            InterruptReason::ProviderError { class } => {
                return Some(AssistantPart::Error {
                    code: TurnErrorCode::Provider(*class),
                    message: class.message().to_owned(),
                });
            }
            InterruptReason::ClientGone => NoticeCode::ClientGone,
            InterruptReason::Cancelled => NoticeCode::Cancelled,
            InterruptReason::Superseded => NoticeCode::Superseded,
            InterruptReason::ToolTimeout => NoticeCode::ToolTimeout,
            InterruptReason::AuditUnavailable => NoticeCode::AuditUnavailable,
            InterruptReason::MaxRounds => NoticeCode::MaxRounds,
            InterruptReason::Shutdown => NoticeCode::Shutdown,
            InterruptReason::Internal => NoticeCode::Internal,
        },
    };
    Some(AssistantPart::Notice { code })
}

/// Derive the display view from a session's transcript and its fold records.
///
/// - A user entry is a user message; its images render as `data:` URLs.
/// - The rounds of one turn merge into one assistant message. A visible round opens with a step
///   boundary; its reasoning, text, and tool calls follow in stream order; each tool part
///   takes its state and its cards from the call's recorded result, followed by the data parts the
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
                            src: data_url(*media_type, data),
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
                            let result = results.get(call.call_id.as_str()).copied();
                            assistant.push(AssistantPart::Tool(tool_part(call, result)));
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
                if let Some(part) = round_end_part(&round.end) {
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

/// A call as its recorded result left it; one without a result yet is still running.
fn tool_part(call: &ToolCallBlock, result: Option<&ToolResultEntry>) -> ToolPart {
    let interactions = result.map_or_else(Vec::new, |result| result.interactions.clone());
    ToolPart {
        tool_call_id: call.call_id.clone(),
        name: call.name.clone(),
        input: result
            .map_or(&call.input, |result| result.input_run(call))
            .clone(),
        interactions,
        state: result.map_or(ToolState::InputAvailable, ToolState::settled),
    }
}

fn seam(fold: &FoldRecord) -> UiMessage {
    UiMessage::Compaction {
        mode: fold.mode,
        memo: fold.memo.clone(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::failure::FailureClass;
    use crate::interact::{InteractionAnswer, Verdict};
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
            interactions: vec![],
            outcome,
            output,
            display: None,
            images: vec![],
            data: vec![],
        })
    }

    /// The part of a call that succeeded with `output`.
    fn available(id: &str, name: &str, output: Value) -> AssistantPart {
        AssistantPart::Tool(ToolPart {
            tool_call_id: id.into(),
            name: name.into(),
            input: json!({}),
            interactions: vec![],
            state: ToolState::OutputAvailable {
                output,
                clipped: false,
                images: vec![],
            },
        })
    }

    /// The part a call of `save_note` derives as, once `result` is recorded of it.
    fn part_of(result: ToolResultEntry) -> ToolPart {
        let entries = [
            user("save it"),
            round(vec![tool_call("c1", "save_note")], RoundEnd::ToolUse),
            Entry::ToolResult(result),
        ];
        let messages = derive_ui_messages(&entries, 0, &[]);
        match &messages[1] {
            UiMessage::Assistant { parts } => match &parts[1] {
                AssistantPart::Tool(part) => part.clone(),
                other => panic!("expected the call, got {other:?}"),
            },
            other => panic!("expected an assistant message, got {other:?}"),
        }
    }

    /// `save_note`'s recorded end.
    fn ended(outcome: ToolOutcome, output: Value) -> ToolResultEntry {
        ToolResultEntry {
            call_id: "c1".into(),
            name: "save_note".into(),
            mutating: true,
            interactions: vec![],
            outcome,
            output,
            display: None,
            images: vec![],
            data: vec![],
        }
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
                interactions: vec![],
                outcome: ToolOutcome::Succeeded,
                output: json!({"count": 0}),
                display: None,
                images: vec![],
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
        let messages = derive_ui_messages(&entries, 0, &[]);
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
                available("c1", "list_notes", json!({"notes": []})),
                available("c2", "note_stats", json!({"count": 0})),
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
        let messages = derive_ui_messages(&entries, 0, &[]);
        let UiMessage::Assistant { parts } = &messages[1] else {
            panic!("expected an assistant message");
        };
        let states: Vec<ToolState> = parts
            .iter()
            .filter_map(|part| match part {
                AssistantPart::Tool(call) => Some(call.state.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            vec![
                ToolState::OutputDenied,
                ToolState::OutputUnknown {
                    error: Some(json!("unknown")),
                    clipped: false
                },
                ToolState::NotExecuted
            ]
        );
        assert_eq!(
            parts.last(),
            Some(&AssistantPart::Notice {
                code: NoticeCode::ToolTimeout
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
    fn a_call_carries_its_cards_and_the_input_that_was_approved() {
        let declined = Interaction::approval("i1", json!({"title": "Hello"})).with_answer(
            InteractionAnswer::Approval(Verdict::Denied {
                reason: Some("三天".into()),
            }),
        );
        let part = part_of(ToolResultEntry {
            interactions: vec![declined.clone()],
            ..ended(
                ToolOutcome::Denied,
                json!({"error": "declined", "reason": "三天"}),
            )
        });
        assert_eq!(part.input, json!({"title": "Hello"}));
        assert_eq!(part.interactions, [declined]);
        assert_eq!(part.state, ToolState::OutputDenied);
        assert_eq!(
            serde_json::to_value(AssistantPart::Tool(part)).unwrap(),
            json!({
                "type": "tool",
                "tool_call_id": "c1",
                "name": "save_note",
                "input": {"title": "Hello"},
                "interactions": [{
                    "kind": "approval",
                    "id": "i1",
                    "input": {"title": "Hello"},
                    "answer": {"approved": false, "reason": "三天"},
                }],
                "state": "output_denied",
            })
        );
    }

    #[test]
    fn a_view_is_given_what_the_tool_says_in_the_place_of_what_the_model_reads() {
        let shown = |outcome, output: Value, display| {
            let part = part_of(ToolResultEntry {
                display,
                ..ended(outcome, output)
            });
            let value = serde_json::to_value(&part).unwrap();
            // The part reads back as it was written, a `null` as a `null`.
            assert_eq!(
                serde_json::from_value::<ToolPart>(value.clone()).unwrap(),
                part
            );
            let fields = value.as_object().unwrap();
            ["output", "error"]
                .iter()
                .find_map(|field| fields.get(*field).cloned())
        };
        let value = json!({"rows": [1, 2], "error": "a member like any other"});
        let error = json!({"error": {"message": "no"}});
        let unknown = json!({"error": "it timed out", "outcome": "unknown"});
        let unseen = json!({"outcome": "unknown"});
        for (outcome, output, own) in [
            (ToolOutcome::Succeeded, value.clone(), Some(value)),
            (ToolOutcome::Failed, error, Some(json!({"message": "no"}))),
            (ToolOutcome::Unknown, unknown, Some(json!("it timed out"))),
            (ToolOutcome::Unknown, unseen, None),
        ] {
            assert_eq!(shown(outcome, output.clone(), None), own);
            for display in [Value::Null, json!(2)] {
                assert_eq!(
                    shown(outcome, output.clone(), Some(display.clone())),
                    Some(display)
                );
            }
        }
    }

    #[test]
    fn what_a_view_is_given_is_cut_to_size_beside_the_word_that_it_was() {
        let long = json!({"text": "x".repeat(100_000)});
        for (output, display) in [(long.clone(), None), (json!(1), Some(long))] {
            let part = part_of(ToolResultEntry {
                display,
                ..ended(ToolOutcome::Succeeded, output)
            });
            let ToolState::OutputAvailable {
                output, clipped, ..
            } = &part.state
            else {
                panic!("expected an output");
            };
            assert!(clipped);
            assert!(output.to_string().len() <= 16 * 1024);
        }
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
        let messages = derive_ui_messages(&entries, 0, &[]);
        assert_eq!(
            messages[1],
            UiMessage::Assistant {
                parts: vec![AssistantPart::Error {
                    code: TurnErrorCode::Provider(FailureClass::RateLimited),
                    message: FailureClass::RateLimited.message().to_owned(),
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
        let messages = derive_ui_messages(&entries, 0, &folds);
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
        let messages = derive_ui_messages(&entries, 0, &[]);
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
            AssistantPart::Tool(ToolPart {
                state: ToolState::InputAvailable,
                ..
            })
        ));
    }

    #[test]
    fn serialization_uses_role_and_type_tags() {
        let value = serde_json::to_value(UiMessage::Assistant {
            parts: vec![
                AssistantPart::StepStart,
                AssistantPart::Notice {
                    code: NoticeCode::Length,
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
}
