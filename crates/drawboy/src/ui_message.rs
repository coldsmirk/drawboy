//! `UiMessage` — the one message shape (PROTOCOL.md §6), and its derivation from a stored
//! transcript.
//!
//! The session detail returns `UiMessage[]` and the client's stream reducer produces
//! `UiMessage[]`: one shape, two sources, no client-side conversion layer. The golden fixtures
//! assert the two derivations agree — [`derive_ui_messages`] over a history must equal the
//! TypeScript reducer over the equivalent frame stream.

use rig::message::{AssistantContent, Message, UserContent};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::history::{
    clip_summary, image_data_url, is_pruned_image_placeholder, reasoning_text,
    tool_result_is_denied, tool_result_is_error, tool_result_text,
};
use crate::lexicon::Lexicon;
use crate::think::strip_think;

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
    /// The compaction seam: its single text part is the memo (empty for a marker observed live
    /// — the memo is server state and appears on reload).
    Compaction {
        parts: Vec<UserPart>,
    },
}

/// One part of a user message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserPart {
    Text {
        text: String,
    },
    /// A data URL, or the original remote URL for URL-sourced content.
    Image {
        src: String,
    },
}

/// One part of an assistant message, in content order.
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
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
}

/// The tool part's state machine (PROTOCOL.md §4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    /// Announced, executing (or about to).
    InputAvailable,
    /// An approval card referenced this call.
    ApprovalRequested,
    /// The card was answered; executing under an approval.
    ApprovalResponded,
    OutputAvailable,
    OutputError,
    OutputDenied,
    /// The turn died with the part unsettled — assigned by the client at stream end, and by
    /// [`derive_ui_messages`] for a stored call with no recorded result.
    Interrupted,
}

/// Derive the display view from a stored transcript.
///
/// - A visible user message becomes `UiMessage::User` (parts in content order; tool-result-only
///   user messages are invisible — they are the seams of one multi-round reply — and pruned-
///   image placeholders are bookkeeping, not content).
/// - Consecutive assistant messages in a multi-turn tool loop merge into one
///   `UiMessage::Assistant`, each source message opening with a [`AssistantPart::StepStart`] —
///   matching what the live stream produced.
/// - A tool part carries its result summary and terminal state once the paired result exists; a
///   call with no recorded result was interrupted before its result arrived.
/// - The synthetic compaction summary (recognized by the deployment's [`Lexicon`] prefix)
///   renders as `UiMessage::Compaction`; its paired acknowledgement is invisible plumbing.
pub fn derive_ui_messages(history: &[Message], lexicon: &Lexicon) -> Vec<UiMessage> {
    // Collect every tool result up front, keyed by call id (verdicts judged on the full text).
    let mut results: std::collections::HashMap<String, (String, ToolState)> =
        std::collections::HashMap::new();
    for message in history {
        if let Message::User { content } = message {
            for item in content.iter() {
                if let UserContent::ToolResult(result) = item {
                    let text = tool_result_text(&result.content);
                    let state = if tool_result_is_denied(&text) {
                        ToolState::OutputDenied
                    } else if tool_result_is_error(&text) {
                        ToolState::OutputError
                    } else {
                        ToolState::OutputAvailable
                    };
                    results.insert(result.id.clone(), (clip_summary(&text), state));
                }
            }
        }
    }

    let mut messages: Vec<UiMessage> = Vec::new();
    let mut assistant_parts: Vec<AssistantPart> = Vec::new();

    fn flush_assistant(parts: &mut Vec<AssistantPart>, out: &mut Vec<UiMessage>) {
        if !parts.is_empty() {
            out.push(UiMessage::Assistant {
                parts: std::mem::take(parts),
            });
        }
    }

    for message in history {
        match message {
            Message::User { content } => {
                let mut parts: Vec<UserPart> = Vec::new();
                for item in content.iter() {
                    match item {
                        UserContent::Text(text) if !is_pruned_image_placeholder(&text.text) => {
                            if !text.text.trim().is_empty() {
                                parts.push(UserPart::Text {
                                    text: text.text.clone(),
                                });
                            }
                        }
                        UserContent::Image(image) => {
                            if let Some(src) = image_data_url(image) {
                                parts.push(UserPart::Image { src });
                            }
                        }
                        _ => {}
                    }
                }
                // Tool-result-only user messages are invisible and must not break the assistant
                // part merge.
                if parts.is_empty() {
                    continue;
                }
                flush_assistant(&mut assistant_parts, &mut messages);
                // The synthetic compaction summary renders as a seam, not a user bubble.
                if let [UserPart::Text { text }] = parts.as_slice()
                    && let Some(summary) = text.strip_prefix(&lexicon.compaction_summary_prefix)
                {
                    messages.push(UiMessage::Compaction {
                        parts: vec![UserPart::Text {
                            text: summary.to_owned(),
                        }],
                    });
                    continue;
                }
                messages.push(UiMessage::User { parts });
            }
            Message::Assistant { content, .. } => {
                let mut opened_step = false;
                for item in content.iter() {
                    match item {
                        AssistantContent::Text(text) => {
                            // Strip inline `<think>` defensively (history is cleaned before
                            // persisting; identity when there is none).
                            let body = strip_think(&text.text);
                            // The synthetic post-compaction acknowledgement is plumbing (it
                            // only exists to keep roles alternating), never display content.
                            if !body.trim().is_empty() && body != lexicon.compaction_ack {
                                if !opened_step {
                                    assistant_parts.push(AssistantPart::StepStart);
                                    opened_step = true;
                                }
                                assistant_parts.push(AssistantPart::Text { text: body });
                            }
                        }
                        AssistantContent::ToolCall(call) => {
                            if !opened_step {
                                assistant_parts.push(AssistantPart::StepStart);
                                opened_step = true;
                            }
                            let (summary, state) = match results.get(&call.id) {
                                Some((summary, state)) => (Some(summary.clone()), *state),
                                None => (None, ToolState::Interrupted),
                            };
                            assistant_parts.push(AssistantPart::Tool {
                                tool_call_id: call.id.clone(),
                                name: call.function.name.clone(),
                                input: call.function.arguments.clone(),
                                state,
                                summary,
                            });
                        }
                        AssistantContent::Reasoning(reasoning) => {
                            let text = reasoning_text(reasoning);
                            if !text.is_empty() {
                                if !opened_step {
                                    assistant_parts.push(AssistantPart::StepStart);
                                    opened_step = true;
                                }
                                assistant_parts.push(AssistantPart::Reasoning { text });
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    flush_assistant(&mut assistant_parts, &mut messages);
    messages
}

#[cfg(test)]
mod tests {
    use rig::OneOrMany;
    use rig::message::{
        Reasoning, ReasoningContent, ToolCall, ToolFunction, ToolResult, ToolResultContent,
    };
    use serde_json::json;

    use super::*;
    use crate::history::build_compacted_history;

    fn lexicon() -> Lexicon {
        Lexicon::default()
    }

    fn tool_loop_history() -> Vec<Message> {
        vec![
            Message::user("有哪些笔记？"),
            Message::Assistant {
                id: None,
                content: OneOrMany::one(AssistantContent::ToolCall(ToolCall::new(
                    "t1".into(),
                    ToolFunction {
                        name: "list_notes".into(),
                        arguments: json!({}),
                    },
                ))),
            },
            Message::User {
                content: OneOrMany::one(UserContent::ToolResult(ToolResult {
                    id: "t1".into(),
                    call_id: None,
                    content: OneOrMany::one(ToolResultContent::text("{\"notes\":[]}")),
                })),
            },
            Message::assistant("目前没有笔记。"),
        ]
    }

    #[test]
    fn display_merges_the_tool_loop_and_pairs_results() {
        let display = derive_ui_messages(&tool_loop_history(), &lexicon());
        assert_eq!(display.len(), 2, "display: {display:?}");
        assert_eq!(
            display[0],
            UiMessage::User {
                parts: vec![UserPart::Text {
                    text: "有哪些笔记？".into()
                }]
            }
        );
        let UiMessage::Assistant { parts } = &display[1] else {
            panic!("expected assistant message");
        };
        // step, tool, step, text — the tool round and the final reply are separate steps.
        assert_eq!(parts.len(), 4, "parts: {parts:?}");
        assert_eq!(parts[0], AssistantPart::StepStart);
        assert!(matches!(
            &parts[1],
            AssistantPart::Tool { tool_call_id, state: ToolState::OutputAvailable, summary: Some(summary), .. }
                if tool_call_id == "t1" && summary == "{\"notes\":[]}"
        ));
        assert_eq!(parts[2], AssistantPart::StepStart);
        assert!(matches!(&parts[3], AssistantPart::Text { text } if text == "目前没有笔记。"));
    }

    #[test]
    fn display_restores_provider_reasoning_summaries() {
        let mut reasoning = Reasoning::new("");
        reasoning.content = vec![ReasoningContent::Summary("Checked the constraints.".into())];
        let history = vec![
            Message::user("Plan it."),
            Message::Assistant {
                id: None,
                content: OneOrMany::many(vec![
                    AssistantContent::Reasoning(reasoning),
                    AssistantContent::text("Here is the plan."),
                ])
                .expect("reasoning and text"),
            },
        ];

        let display = derive_ui_messages(&history, &lexicon());
        let UiMessage::Assistant { parts } = &display[1] else {
            panic!("expected assistant message");
        };
        assert_eq!(
            parts,
            &[
                AssistantPart::StepStart,
                AssistantPart::Reasoning {
                    text: "Checked the constraints.".into(),
                },
                AssistantPart::Text {
                    text: "Here is the plan.".into(),
                },
            ]
        );
    }

    #[test]
    fn display_classifies_error_denied_and_interrupted_states() {
        let mut history = tool_loop_history();
        // Error result.
        history[2] = Message::User {
            content: OneOrMany::one(UserContent::ToolResult(ToolResult {
                id: "t1".into(),
                call_id: None,
                content: OneOrMany::one(ToolResultContent::text("{\"error\":\"unknown note\"}")),
            })),
        };
        let display = derive_ui_messages(&history, &lexicon());
        let UiMessage::Assistant { parts } = &display[1] else {
            panic!("expected assistant message");
        };
        assert!(matches!(
            &parts[1],
            AssistantPart::Tool {
                state: ToolState::OutputError,
                ..
            }
        ));

        // Denied result (marker key, never substring).
        history[2] = Message::User {
            content: OneOrMany::one(UserContent::ToolResult(ToolResult {
                id: "t1".into(),
                call_id: None,
                content: OneOrMany::one(ToolResultContent::text(
                    "{\"error\":\"The user declined this operation.\",\"denied\":true}",
                )),
            })),
        };
        let display = derive_ui_messages(&history, &lexicon());
        let UiMessage::Assistant { parts } = &display[1] else {
            panic!("expected assistant message");
        };
        assert!(matches!(
            &parts[1],
            AssistantPart::Tool {
                state: ToolState::OutputDenied,
                ..
            }
        ));

        // No result at all → interrupted.
        let interrupted = derive_ui_messages(&history[..2], &lexicon());
        let UiMessage::Assistant { parts } = &interrupted[1] else {
            panic!("expected assistant message");
        };
        assert!(matches!(
            &parts[1],
            AssistantPart::Tool {
                state: ToolState::Interrupted,
                summary: None,
                ..
            }
        ));
    }

    #[test]
    fn compacted_history_renders_seam_not_bubbles() {
        let kept = tool_loop_history();
        let history = build_compacted_history("目标：整理笔记。已完成 X。", kept, &lexicon());
        let display = derive_ui_messages(&history, &lexicon());
        assert_eq!(
            display[0],
            UiMessage::Compaction {
                parts: vec![UserPart::Text {
                    text: "目标：整理笔记。已完成 X。".into()
                }]
            }
        );
        // The ack is invisible; the kept exchange follows untouched.
        assert!(matches!(&display[1], UiMessage::User { .. }));
        assert_eq!(display.len(), 3);
    }

    #[test]
    fn ui_messages_serialize_with_role_and_type_tags() {
        let message = UiMessage::Assistant {
            parts: vec![
                AssistantPart::StepStart,
                AssistantPart::Tool {
                    tool_call_id: "t1".into(),
                    name: "list_notes".into(),
                    input: json!({}),
                    state: ToolState::OutputAvailable,
                    summary: Some("{}".into()),
                },
            ],
        };
        assert_eq!(
            serde_json::to_value(&message).unwrap(),
            json!({
                "role": "assistant",
                "parts": [
                    { "type": "step_start" },
                    {
                        "type": "tool",
                        "tool_call_id": "t1",
                        "name": "list_notes",
                        "input": {},
                        "state": "output_available",
                        "summary": "{}",
                    },
                ],
            })
        );
    }
}
