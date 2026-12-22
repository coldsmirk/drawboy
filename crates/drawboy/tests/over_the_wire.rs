//! Turns over real HTTP: rig's DeepSeek client and SSE decoder against the scripted mock
//! provider — the transport path the engine's unit tests stub out (stream decoding, request
//! shapes, usage normalization, failure classification, the summarizer's non-streaming call).

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use drawboy::mock::{
    ScriptedResponse, completion, finish_chunk_with_cached_usage, finish_chunk_with_usage,
    mock_config, reasoning_chunk, sse, start_mock, text_chunk, tool_call_parts,
};
use drawboy::{
    AssistantContent, AssistantEntry, Entry, FailureClass, FinishReason, Frame, History,
    InteractionAnswer, InterruptReason, Origin, RequestPurpose, RoundEnd, TokenUsage, ToolOutcome,
    TurnEnd, TurnErrorCode, TurnPolicy, UserContent, UserEntry, Verdict,
};
use serde_json::json;

use common::{Script, drive, note_tools};

#[tokio::test]
async fn a_tool_turn_round_trips_through_the_deepseek_dialect() {
    let (provider, config) = start_mock(vec![
        sse(&[
            reasoning_chunk("Let me look."),
            tool_call_parts(0, Some("call_a"), Some("get_note"), "{\"id\":"),
            tool_call_parts(0, None, None, "7}"),
            finish_chunk_with_cached_usage("tool_calls", 1_000, 800, 20),
        ]),
        sse(&[
            text_chunk("It is called "),
            text_chunk("Old."),
            finish_chunk_with_usage("stop", 1_100, 10),
        ]),
    ])
    .await;
    let run = drive(
        &config,
        Script {
            tools: note_tools(),
            ..Script::default()
        },
    )
    .await;
    assert_eq!(run.outcome.end, TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(run.results(), [("get_note", ToolOutcome::Succeeded)]);

    // The call streamed under one drawboy id, its input parsed from the fragments.
    let available = run
        .frames
        .iter()
        .find_map(|frame| match frame {
            Frame::ToolInputAvailable {
                tool_call_id,
                input,
                ..
            } => Some((tool_call_id.clone(), input.clone())),
            _ => None,
        })
        .expect("the call completed");
    assert_eq!(available.1, json!({ "id": 7 }));
    for frame in &run.frames {
        if let Frame::ToolInputStart { tool_call_id, .. }
        | Frame::ToolInputDelta { tool_call_id, .. } = frame
        {
            assert_eq!(*tool_call_id, available.0);
        }
    }

    // Usage is normalized: the cached part of the prompt is split out.
    assert_eq!(
        run.outcome.usage[0].usage,
        TokenUsage {
            input: 200,
            cache_read: 800,
            cache_write: 0,
            output: 20,
            reasoning: 0,
        }
    );

    // The second request replays the round natively: the provider's call id, and the reasoning
    // DeepSeek requires back within a tool-calling turn.
    let requests = provider.requests().await;
    assert_eq!(requests.len(), 2);
    let second = &requests[1];
    assert_eq!(second["stream"], true);
    assert_eq!(second["tools"][0]["function"]["name"], "get_note");
    let messages = second["messages"].as_array().unwrap();
    let assistant = messages
        .iter()
        .find(|message| message["role"] == "assistant")
        .expect("the replayed round");
    assert_eq!(assistant["tool_calls"][0]["id"], "call_a");
    assert_eq!(assistant["reasoning_content"], "Let me look.");
    let result = messages
        .iter()
        .find(|message| message["role"] == "tool")
        .expect("the replayed result");
    assert_eq!(result["tool_call_id"], "call_a");
}

#[tokio::test]
async fn an_approved_save_runs_after_the_card() {
    let (_provider, config) = start_mock(vec![
        sse(&[
            tool_call_parts(
                0,
                Some("call_s"),
                Some("save_note"),
                "{\"id\":7,\"title\":\"Hello\"}",
            ),
            finish_chunk_with_usage("tool_calls", 500, 10),
        ]),
        sse(&[
            text_chunk("Saved."),
            finish_chunk_with_usage("stop", 600, 5),
        ]),
    ])
    .await;
    let run = drive(
        &config,
        Script {
            tools: note_tools(),
            answers: vec![InteractionAnswer::Approval(Verdict::Approved)],
            ..Script::default()
        },
    )
    .await;
    assert_eq!(run.results(), [("save_note", ToolOutcome::Succeeded)]);
    assert!(
        run.frames
            .iter()
            .any(|frame| matches!(frame, Frame::InteractionResolved { .. }))
    );
}

#[tokio::test]
async fn a_rate_limit_is_retried() {
    let (provider, config) = start_mock(vec![
        ScriptedResponse::Error {
            status: StatusCode::TOO_MANY_REQUESTS,
            body: json!({ "error": { "message": "Rate limit reached", "type": "rate_limit_error" } }),
            retry_after: Some(1),
        },
        sse(&[text_chunk("Back."), finish_chunk_with_usage("stop", 100, 2)]),
    ])
    .await;
    let run = drive(&config, Script::default()).await;
    assert_eq!(run.outcome.end, TurnEnd::Finished(FinishReason::Stop));
    let retry = run
        .frames
        .iter()
        .find_map(|frame| match frame {
            Frame::Retry {
                attempt,
                code,
                delay_ms,
                ..
            } => Some((*attempt, *code, *delay_ms)),
            _ => None,
        })
        .expect("a retry frame");
    assert_eq!(retry.0, 1);
    assert_eq!(retry.1, FailureClass::RateLimited);
    // The provider's `Retry-After` sets the wait.
    assert_eq!(retry.2, 1_000);
    assert_eq!(provider.calls(), 2);
}

#[tokio::test]
async fn an_authentication_failure_is_final() {
    let (provider, config) = start_mock(vec![ScriptedResponse::error(
        StatusCode::UNAUTHORIZED,
        json!({ "error": { "message": "Authentication Fails", "type": "authentication_error" } }),
    )])
    .await;
    let run = drive(&config, Script::default()).await;
    assert_eq!(
        run.outcome.end,
        TurnEnd::Interrupted(InterruptReason::ProviderError {
            class: FailureClass::Authentication
        })
    );
    assert_eq!(provider.calls(), 1);
    assert!(
        run.frames
            .iter()
            .any(|frame| matches!(frame, Frame::Error { code, .. } if *code == TurnErrorCode::Provider(FailureClass::Authentication)))
    );
}

#[tokio::test]
async fn an_unreachable_provider_is_a_network_failure() {
    // A port nothing listens on.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let run = drive(&mock_config(address), Script::default()).await;
    assert_eq!(
        run.outcome.end,
        TurnEnd::Interrupted(InterruptReason::ProviderError {
            class: FailureClass::Network
        })
    );
    let retries = run
        .frames
        .iter()
        .filter(|frame| matches!(frame, Frame::Retry { .. }))
        .count();
    assert_eq!(retries, 2);
}

#[tokio::test]
async fn a_provider_that_never_answers_times_out_and_is_retried() {
    let (provider, config) = start_mock(vec![
        ScriptedResponse::Hang,
        sse(&[text_chunk("Here."), finish_chunk_with_usage("stop", 100, 2)]),
    ])
    .await;
    let run = drive(
        &config,
        Script {
            policy: TurnPolicy {
                stall_timeout: Duration::from_millis(300),
                ..Script::default().policy
            },
            ..Script::default()
        },
    )
    .await;
    assert_eq!(run.outcome.end, TurnEnd::Finished(FinishReason::Stop));
    assert!(run.frames.iter().any(|frame| matches!(
        frame,
        Frame::Retry {
            code: FailureClass::Timeout,
            ..
        }
    )));
    assert_eq!(provider.calls(), 2);
}

fn exchange(index: usize, bytes: usize) -> [Entry; 2] {
    [
        Entry::User(UserEntry {
            message_id: format!("h{index}"),
            content: vec![UserContent::Text {
                text: "x".repeat(bytes),
            }],
        }),
        Entry::Assistant(AssistantEntry {
            origin: Origin {
                provider: "deepseek".into(),
                model: drawboy::mock::MOCK_MODEL.into(),
                wire: None,
            },
            content: vec![AssistantContent::text("y".repeat(bytes))],
            end: RoundEnd::Stop,
            usage: None,
        }),
    ]
}

#[tokio::test]
async fn a_context_overflow_folds_through_the_summarizer_and_retries() {
    let (provider, config) = start_mock(vec![
        ScriptedResponse::error(
            StatusCode::BAD_REQUEST,
            json!({ "error": {
                "message": "This model's maximum context length is 131072 tokens. However, you requested 140000 tokens.",
                "type": "invalid_request_error",
                "code": "invalid_request_error",
            } }),
        ),
        completion("The user renamed notes; nothing is pending."),
        sse(&[text_chunk("Done."), finish_chunk_with_usage("stop", 300, 3)]),
    ])
    .await;
    let tail: Vec<Entry> = (0..6).flat_map(|index| exchange(index, 20_000)).collect();
    // Keep the verbatim tail small enough that the fold has something to cover.
    let mut policy = Script::default().policy;
    policy.compaction.keep_recent_tokens = 4_000;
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
    assert_eq!(run.outcome.end, TurnEnd::Finished(FinishReason::Stop));
    assert_eq!(run.outcome.folds.len(), 1);
    assert_eq!(
        run.outcome.folds[0].memo.as_deref(),
        Some("The user renamed notes; nothing is pending.")
    );
    assert!(
        run.outcome
            .usage
            .iter()
            .any(|usage| usage.purpose == RequestPurpose::Compaction)
    );
    let requests = provider.requests().await;
    assert_eq!(requests.len(), 3);
    // The summarizer's request: not streamed, no tools.
    assert_ne!(requests[1]["stream"], true);
    assert!(
        requests[1]
            .get("tools")
            .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty))
    );
    // The retried round carries the memo instead of the folded exchanges.
    let retried = requests[2].to_string();
    assert!(retried.contains("nothing is pending"));
    assert!(retried.len() < requests[0].to_string().len());
}
