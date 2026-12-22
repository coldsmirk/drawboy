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

/// One streamed protocol frame (PROTOCOL.md §3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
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
        id: String,
        name: String,
    },
    /// A fragment of a streaming tool call's raw argument text.
    ToolInputDelta {
        id: String,
        delta: String,
    },
    /// The model finished a tool call; the input is complete.
    ToolInputAvailable {
        id: String,
        name: String,
        input: Value,
    },
    /// The tool succeeded. `summary` is the display-clipped rendering of its output.
    ToolOutputAvailable {
        id: String,
        name: String,
        summary: String,
    },
    /// The tool's output is an error value — or its arguments were refused before it ran.
    ToolOutputError {
        id: String,
        name: String,
        summary: String,
    },
    /// The user denied the approval card; the tool never ran.
    ToolOutputDenied {
        id: String,
        name: String,
        summary: String,
        /// What the user said instead of approving (absent when they only declined).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        words: Option<String>,
    },
    /// The call began and its end was never observed: its effect may or may not have happened.
    ToolOutputUnknown {
        id: String,
        name: String,
        summary: String,
    },
    /// The turn ended before the call ran: it changed nothing.
    ToolOutputInterrupted {
        id: String,
        name: String,
        summary: String,
    },
    /// A tool parked awaiting the user (approval or question card). Answers travel over REST.
    InteractionRequest {
        id: String,
        tool_call_id: String,
        kind: InteractionKind,
        name: String,
        payload: Value,
    },
    /// The parked tool unparked (an answer arrived — on this or any replica).
    InteractionResolved {
        id: String,
        tool_call_id: String,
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
    /// The turn failed. `code` is machine-readable; `message` is display-ready.
    Error {
        code: String,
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

/// What a parked interaction is asking of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionKind {
    /// The model asked clarifying questions; the payload is the question list.
    Question,
    /// A tool that needs approval wants to run; the payload is its input.
    Approval,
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
pub enum CompactionMode {
    /// An LLM-written memo replaced the older part of the conversation.
    Summary,
    /// The context watermark advanced without a new memo (the summarizer's fallback).
    Truncate,
}

/// Why the runtime terminated a turn (PROTOCOL.md §3.1) — distinct from a provider `error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

/// How a turn ended (PROTOCOL.md §3.1 `finish`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
    use serde_json::json;

    #[test]
    fn frames_serialize_with_snake_case_type_tags() {
        assert_eq!(
            serde_json::to_value(Frame::ToolOutputInterrupted {
                id: "call_1".into(),
                name: "save_note".into(),
                summary: "{}".into(),
            })
            .unwrap(),
            json!({
                "type": "tool_output_interrupted",
                "id": "call_1",
                "name": "save_note",
                "summary": "{}",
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
                id: "call_1".into(),
                delta: "{\"ti".into(),
            },
            Frame::InteractionRequest {
                id: "i1".into(),
                tool_call_id: "call_1".into(),
                kind: InteractionKind::Approval,
                name: "save_note".into(),
                payload: json!({"title": "x"}),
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
                code: "rate_limited".into(),
                message: "slow down".into(),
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
