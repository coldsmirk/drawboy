//! The wire frames: the Rust form of docs/PROTOCOL.md §3, serialized 1:1 onto the chat SSE
//! stream (snake_case `type` tag). The TypeScript side (`packages/core/src/protocol.ts`) is
//! verified against the golden fixtures under `protocol/fixtures/` — every frame kind, and real
//! turns recorded end to end — so the two sides cannot drift silently.
//!
//! Division of labor: the turn engine ([`crate::run_turn`]) emits every content frame — blocks,
//! steps, tools, interactions, data, retries, compaction, usage — and a failed turn's `error` /
//! `abort`; the host kit emits the lifecycle frames around it: `turn_start`, the commit's own
//! `error` / `abort`, and the terminal `finish`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::failure::FailureClass;
use crate::interact::{Interaction, InteractionAnswer};
use crate::ui_message::ShownImage;

/// One streamed protocol frame (PROTOCOL.md §3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Frame {
    /// First frame of every turn: the session (fresh or existing), the send identity, and the
    /// transcript position of the turn's first entry — `GET /sessions/{id}?since=<position>`
    /// reads back exactly this turn.
    TurnStart {
        session_id: String,
        message_id: String,
        position: u32,
    },
    /// One provider round begins (one request to the model).
    StepStart,
    /// The round settled: the model finished, or every tool call it made has an outcome.
    StepEnd,
    TextStart {
        id: String,
    },
    TextDelta {
        id: String,
        delta: String,
    },
    TextEnd {
        id: String,
    },
    ReasoningStart {
        id: String,
    },
    ReasoningDelta {
        id: String,
        delta: String,
    },
    ReasoningEnd {
        id: String,
    },
    /// The model began a tool call; its arguments stream as `tool_input_delta` frames.
    ToolInputStart {
        tool_call_id: String,
        name: String,
    },
    /// A fragment of a streaming tool call's raw argument text.
    ToolInputDelta {
        tool_call_id: String,
        delta: String,
    },
    /// The model finished a tool call; the input is complete.
    ToolInputAvailable {
        tool_call_id: String,
        name: String,
        input: Value,
    },
    /// The tool succeeded: `output` is what its view is given ([`crate::ToolOutput`]).
    ToolOutputAvailable {
        tool_call_id: String,
        name: String,
        output: Value,
        /// Whether `output` was cut to what a view is given.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipped: bool,
        /// The images the tool gave beside it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ShownImage>,
    },
    /// The tool failed, or its input was refused before it ran.
    ToolOutputError {
        tool_call_id: String,
        name: String,
        error: Value,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipped: bool,
    },
    /// The call may have taken effect: its tool says so, with an `error`, or its end was never
    /// observed, with none.
    ToolOutputUnknown {
        tool_call_id: String,
        name: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::json::present"
        )]
        error: Option<Value>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipped: bool,
    },
    /// The user denied the call: it never ran. Why, where they said, is in the `answer` of the
    /// `interaction_resolved` before it.
    ToolOutputDenied {
        tool_call_id: String,
        name: String,
    },
    /// The turn ended before the call ran: it changed nothing.
    ToolNotExecuted {
        tool_call_id: String,
        name: String,
    },
    /// The call waits on the user. Answers travel over REST.
    InteractionRequest {
        tool_call_id: String,
        name: String,
        /// The card, without an answer.
        interaction: Interaction,
    },
    /// The card has its answer — given on this or any replica.
    InteractionResolved {
        tool_call_id: String,
        interaction_id: String,
        answer: InteractionAnswer,
    },
    /// Host extension frame, emitted by the tool call `tool_call_id` while it runs.
    Data {
        tool_call_id: String,
        data_type: String,
        payload: Value,
    },
    /// Context-occupancy snapshot: end of every turn, and after each fold.
    Usage {
        used: u64,
        max: u32,
        source: UsageSource,
    },
    /// A history fold began.
    CompactionStart,
    /// The fold settled. Always exactly one per `compaction_start`.
    CompactionEnd {
        mode: CompactionMode,
        failed: bool,
        /// The memo now standing in for the folded past (absent for a truncation or a failure).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memo: Option<String>,
    },
    /// A provider request failed transiently before producing output; it is retried after
    /// `delay_ms`.
    Retry {
        attempt: u32,
        max_attempts: u32,
        delay_ms: u64,
        code: FailureClass,
    },
    /// The turn failed. A view says it by its `code`; `message` is English, for whoever diagnoses.
    Error {
        code: TurnErrorCode,
        message: String,
    },
    /// The runtime terminated the turn — machine-readable; the client localizes.
    Abort {
        reason: AbortReason,
    },
    /// Terminal. Always the last frame; exactly one per stream.
    Finish {
        reason: FinishReason,
    },
}

/// What failed in a turn (PROTOCOL.md §3.2 `error`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
#[non_exhaustive]
pub enum TurnErrorCode {
    /// The provider request failed.
    Provider(FailureClass),
    /// The turn's record did not land with its end.
    Commit(CommitFailure),
}

/// How a turn's commit failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum CommitFailure {
    /// Storage is unavailable; the commit is retried in the background.
    #[serde(rename = "commit_pending")]
    Pending,
    /// Storage refused the commit; what the turn's checkpoints recorded stands.
    #[serde(rename = "commit_failed")]
    Failed,
}

impl TurnErrorCode {
    /// What happened, in English: for logs and for whoever diagnoses. A view speaks by the code.
    pub fn message(self) -> &'static str {
        match self {
            TurnErrorCode::Provider(class) => class.message(),
            TurnErrorCode::Commit(CommitFailure::Pending) => {
                "the end of this turn is not saved yet: storage is unavailable and the server keeps \
                 retrying"
            }
            TurnErrorCode::Commit(CommitFailure::Failed) => {
                "the end of this turn could not be saved: storage refused it; what was recorded \
                 before it stands"
            }
        }
    }
}

/// Where a [`Frame::Usage`] snapshot's numbers came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// The provider's own token accounting.
    Reported,
    /// A local byte-based estimate.
    Estimated,
}

/// How a compaction reduced the context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CompactionMode {
    /// An LLM-written memo replaced the older part of the conversation.
    Summary,
    /// The context watermark advanced without a new memo (the summarizer's fallback).
    Truncate,
}

/// Why the runtime terminated a turn (PROTOCOL.md §3.2) — distinct from a provider `error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum AbortReason {
    /// The user cancelled the turn.
    Cancelled,
    /// Another turn claimed the session after missed lease renewals.
    Superseded,
    /// A tool overran its runtime budget; its side effect may have happened.
    ToolTimeout,
    /// A durable checkpoint could not be written; the turn stopped before its next side effect.
    AuditUnavailable,
    /// The server began shutting down.
    Shutdown,
    /// The turn failed unexpectedly inside the server.
    Internal,
}

/// How a turn ended (PROTOCOL.md §3.2 `finish`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FinishReason {
    /// The model finished its reply.
    Stop,
    /// The reply stopped at the output token limit.
    Length,
    /// The provider's content filter stopped the reply.
    ContentFilter,
    /// The turn reached its tool-round limit.
    MaxRounds,
    /// The turn failed (an `error` frame precedes).
    Error,
    /// The runtime terminated the turn (an `abort` frame precedes).
    Aborted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interact::Verdict;
    use serde_json::json;

    #[test]
    fn frames_serialize_with_snake_case_type_tags() {
        assert_eq!(
            serde_json::to_value(Frame::ToolOutputUnknown {
                tool_call_id: "call_1".into(),
                name: "save_note".into(),
                error: Some(Value::Null),
                clipped: false,
            })
            .unwrap(),
            json!({
                "type": "tool_output_unknown",
                "tool_call_id": "call_1",
                "name": "save_note",
                "error": null,
            })
        );
        assert_eq!(
            serde_json::to_value(Frame::Finish {
                reason: FinishReason::MaxRounds
            })
            .unwrap(),
            json!({"type": "finish", "reason": "max_rounds"})
        );
        assert_eq!(
            serde_json::to_value(Frame::Retry {
                attempt: 1,
                max_attempts: 3,
                delay_ms: 2000,
                code: FailureClass::Overloaded,
            })
            .unwrap(),
            json!({"type": "retry", "attempt": 1, "max_attempts": 3, "delay_ms": 2000, "code": "overloaded"})
        );
        assert_eq!(
            serde_json::to_value(Frame::CompactionEnd {
                mode: CompactionMode::Truncate,
                failed: false,
                memo: None,
            })
            .unwrap(),
            json!({"type": "compaction_end", "mode": "truncate", "failed": false})
        );
    }

    #[test]
    fn frames_round_trip_through_json() {
        let frames = vec![
            Frame::TurnStart {
                session_id: "s1".into(),
                message_id: "m1".into(),
                position: 4,
            },
            Frame::TextDelta {
                id: "b1".into(),
                delta: "你好".into(),
            },
            Frame::ToolInputDelta {
                tool_call_id: "call_1".into(),
                delta: "{\"ti".into(),
            },
            Frame::ToolOutputUnknown {
                tool_call_id: "call_1".into(),
                name: "save_note".into(),
                error: Some(Value::Null),
                clipped: false,
            },
            Frame::ToolOutputUnknown {
                tool_call_id: "call_1".into(),
                name: "save_note".into(),
                error: None,
                clipped: false,
            },
            Frame::InteractionRequest {
                tool_call_id: "call_1".into(),
                name: "save_note".into(),
                interaction: Interaction::approval("i1", json!({"title": "x"})),
            },
            Frame::InteractionResolved {
                tool_call_id: "call_1".into(),
                interaction_id: "i1".into(),
                answer: InteractionAnswer::Approval(Verdict::Approved),
            },
            Frame::Usage {
                used: 1200,
                max: 131_072,
                source: UsageSource::Reported,
            },
            Frame::CompactionEnd {
                mode: CompactionMode::Summary,
                failed: false,
                memo: Some("earlier".into()),
            },
            Frame::Data {
                tool_call_id: "call_1".into(),
                data_type: "notes.saved".into(),
                payload: json!({"id": 7}),
            },
            Frame::Error {
                code: TurnErrorCode::Provider(FailureClass::RateLimited),
                message: "slow down".into(),
            },
            Frame::Error {
                code: TurnErrorCode::Commit(CommitFailure::Pending),
                message: "later".into(),
            },
            Frame::Abort {
                reason: AbortReason::Cancelled,
            },
            Frame::Finish {
                reason: FinishReason::Stop,
            },
        ];
        for frame in frames {
            let value = serde_json::to_value(&frame).unwrap();
            let back: Frame = serde_json::from_value(value).unwrap();
            assert_eq!(back, frame);
        }
    }
}
