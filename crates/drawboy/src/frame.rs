//! The wire frames: the Rust form of docs/PROTOCOL.md §3, serialized 1:1 onto the chat SSE
//! stream (snake_case `type` tag). The golden fixtures under `protocol/fixtures/` pin every
//! variant's JSON shape; `@coldsmirk/drawboy-core` parses the same files, so the two sides
//! cannot drift silently.
//!
//! Division of labor: the core loop ([`crate::run_turn`]) emits content frames — blocks, steps,
//! tools, interactions, usage; the host kit (drawboy-axum) emits lifecycle frames —
//! `turn_start`, the compaction pair, `error` / `abort`, `finish`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// One streamed protocol frame (PROTOCOL.md §3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    /// First frame of every turn: the session (fresh or existing) and the send identity.
    TurnStart {
        session_id: Uuid,
        message_id: Uuid,
    },
    /// One provider round begins.
    StepStart,
    /// The round settled (its tool calls resolved, or the model finished).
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
    /// The model invoked a tool with complete arguments; execution starts now.
    ToolInputAvailable {
        id: String,
        name: String,
        input: Value,
    },
    /// The tool succeeded. `summary` is the display-truncated rendering of the result (the
    /// model always reads the full result server-side).
    ToolOutputAvailable {
        id: String,
        name: String,
        summary: String,
    },
    /// The tool's result is an error value (top-level `error` key — errors never break the
    /// turn).
    ToolOutputError {
        id: String,
        name: String,
        summary: String,
    },
    /// The user denied the approval card; the tool never executed.
    ToolOutputDenied {
        id: String,
        name: String,
        summary: String,
    },
    /// A tool parked awaiting the user (approval or question card). `tool_call_id` binds the
    /// card to its tool part when the executing call is determinate (see `ExecutionCursor`);
    /// answers travel over REST, never the stream.
    InteractionRequest {
        id: Uuid,
        tool_call_id: Option<String>,
        kind: InteractionKind,
        name: String,
        payload: Value,
    },
    /// The parked tool unparked (an answer arrived — on this or any replica). Clears the card;
    /// the following `tool_output_*` frame carries the outcome.
    InteractionResolved {
        id: Uuid,
        tool_call_id: Option<String>,
    },
    /// Context-occupancy snapshot: end of every turn, and after each fold.
    Usage {
        used: u64,
        max: u32,
        source: UsageSource,
    },
    /// A history fold began (pre-send precheck or post-turn auto-fold).
    CompactionStart,
    /// The fold settled. Always exactly one per `compaction_start`.
    CompactionEnd {
        mode: CompactionMode,
        failed: bool,
    },
    /// Host extension frame: domain events streamed by host tools without forking the protocol.
    Data {
        data_type: String,
        payload: Value,
    },
    /// The turn failed with a display-ready message (provider failures).
    Error {
        message: String,
    },
    /// The runtime terminated the turn — machine-readable, the client localizes.
    Abort {
        reason: AbortReason,
    },
    /// Terminal. Always the last frame; exactly one per stream.
    Finish,
}

/// What a parked interaction is asking of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionKind {
    /// The model asked clarifying questions (`ask_question`); the payload is the question list.
    Question,
    /// A mutating tool wants to run; the payload is the pending action, and the user approves
    /// or denies it.
    Approval,
}

/// Where a [`Frame::Usage`] snapshot's numbers came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// The provider's own token accounting (exact).
    Reported,
    /// A local byte-based estimate (no usage was reported, or nothing has run yet).
    Estimated,
}

/// How a compaction reduced the context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionMode {
    /// An LLM-written memo replaced the older exchanges.
    Summary,
    /// The context watermark advanced without a memo (the fallback when summarization failed).
    Truncate,
}

/// Why the runtime terminated a turn (PROTOCOL.md §3.1) — distinct from a provider `error`:
/// every reason here is machine-classifiable, so clients localize instead of parsing prose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbortReason {
    /// Another turn claimed the session after missed lease renewals.
    Superseded,
    /// No event arrived from the provider within the per-event deadline.
    Stalled,
    /// A pending tool call did not settle within the tool-runtime budget; its side effect may
    /// have happened (the transcript records it result-unknown).
    ToolTimeout,
    /// A durable checkpoint could not be persisted; the turn stopped before its next side
    /// effect (no mutation may outrun its record).
    AuditUnavailable,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frames_serialize_with_snake_case_type_tags() {
        assert_eq!(
            serde_json::to_value(Frame::ToolOutputAvailable {
                id: "toolu_1".into(),
                name: "list_notes".into(),
                summary: "{}".into(),
            })
            .unwrap(),
            json!({
                "type": "tool_output_available",
                "id": "toolu_1",
                "name": "list_notes",
                "summary": "{}",
            })
        );
        assert_eq!(
            serde_json::to_value(Frame::Finish).unwrap(),
            json!({"type": "finish"})
        );
        assert_eq!(
            serde_json::to_value(Frame::Abort {
                reason: AbortReason::ToolTimeout
            })
            .unwrap(),
            json!({"type": "abort", "reason": "tool_timeout"})
        );
    }

    #[test]
    fn frames_round_trip_through_json() {
        let frames = vec![
            Frame::TurnStart {
                session_id: Uuid::nil(),
                message_id: Uuid::nil(),
            },
            Frame::TextDelta {
                id: "b1".into(),
                delta: "你好".into(),
            },
            Frame::InteractionRequest {
                id: Uuid::nil(),
                tool_call_id: Some("call_1".into()),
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
            },
            Frame::Data {
                data_type: "notes.saved".into(),
                payload: json!({"id": 7}),
            },
        ];
        for frame in frames {
            let value = serde_json::to_value(&frame).unwrap();
            let back: Frame = serde_json::from_value(value).unwrap();
            assert_eq!(back, frame);
        }
    }
}
