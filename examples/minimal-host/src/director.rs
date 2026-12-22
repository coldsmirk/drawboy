//! The offline provider: an OpenAI-compatible endpoint that answers by RULES over the incoming
//! request instead of a fixed script — so the demo is interactive without any API key. Built on
//! `drawboy::mock`'s chunk builders (the same SSE dialect the core's e2e harness speaks).
//!
//! The playbook it acts out:
//! - a user message mentioning saving → reasoning + a `save_note` tool call (the approval
//!   card path; denial produces a distinct reply),
//! - a user message asking it to choose/decide → an `ask_question` call (the elicitation card),
//! - anything else → reasoning + a `list_notes` call, then a summary of what came back,
//! - a `tool` message → the round's closing text derived from that tool's result.

use axum::Json;
use axum::response::IntoResponse;
use drawboy::mock::{finish_chunk_with_usage, reasoning_chunk, sse, text_chunk, tool_call_chunk};
use serde_json::Value;

/// The mock accounting on the closing chunk: enough occupancy to render a visible gauge.
const PROMPT_TOKENS: u64 = 2_400;
const COMPLETION_TOKENS: u64 = 120;

pub async fn completions(Json(body): Json<Value>) -> axum::response::Response {
    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let last = messages.last().cloned().unwrap_or(Value::Null);
    let role = last["role"].as_str().unwrap_or_default();
    // The turn's message rides after the host's environment block; the rules read the user's own
    // words.
    let content = last["content"].as_str().unwrap_or_default();
    let content = content
        .rsplit_once("</environment_context>")
        .map_or(content, |(_, message)| message)
        .trim()
        .to_owned();
    // Unique per request within a conversation (the history only grows) — real providers mint
    // unique call ids, and the transcript derivation keys results by them.
    let call_id = format!("call_{}", messages.len());

    let chunks = if role == "tool" {
        closing_round(&content)
    } else {
        opening_round(&content, &call_id)
    };

    let drawboy::mock::ScriptedResponse::Sse(payload) = sse(&chunks) else {
        unreachable!("sse always builds an Sse response");
    };
    ([("content-type", "text/event-stream")], payload).into_response()
}

/// The first round of a turn: pick a tool by the user's wording.
fn opening_round(content: &str, call_id: &str) -> Vec<Value> {
    let words = content.to_lowercase();
    let wants_save = words.contains("save");
    let wants_question = words.contains("choose") || words.contains("decide");

    if wants_save {
        let title: String = content
            .split_once(':')
            .map(|(_, title)| title)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or("Untitled note")
            .chars()
            .take(40)
            .collect();

        return vec![
            reasoning_chunk(
                "The user wants a note saved — this mutates state, so the host will show an approval card.",
            ),
            tool_call_chunk(
                "save_note",
                call_id,
                &serde_json::json!({ "title": title }).to_string(),
            ),
            drawboy::mock::finish_chunk("tool_calls"),
        ];
    }

    if wants_question {
        return vec![
            reasoning_chunk("A decision forks the work — ask instead of guessing."),
            tool_call_chunk(
                "ask_question",
                call_id,
                &serde_json::json!({
                    "questions": [{
                        "question": "How should your notes be sorted?",
                        "options": [
                            { "label": "By date", "description": "The latest first" },
                            { "label": "By topic", "description": "Notes on one topic together" },
                        ],
                        "multi_select": false,
                    }]
                })
                .to_string(),
            ),
            drawboy::mock::finish_chunk("tool_calls"),
        ];
    }

    vec![
        reasoning_chunk("Look at the notes before answering."),
        tool_call_chunk("list_notes", call_id, "{}"),
        drawboy::mock::finish_chunk("tool_calls"),
    ]
}

/// A later round: the last message is a tool result — close the turn with text about it.
fn closing_round(result: &str) -> Vec<Value> {
    let value: Value = serde_json::from_str(result).unwrap_or(Value::Null);

    let error = value.get("error").and_then(Value::as_str);
    let reply = if error.is_some_and(|error| error.contains("declined")) {
        "You declined, so nothing was saved.".to_owned()
    } else if let Some(error) = error {
        format!("That did not work: {error}")
    } else if let Some(notes) = value.get("notes").and_then(Value::as_array) {
        let titles: Vec<&str> = notes
            .iter()
            .filter_map(|note| note["title"].as_str())
            .collect();
        if titles.is_empty() {
            "There are no notes yet. Ask me to save one, for example: “Save a note: Buy milk”."
                .to_owned()
        } else {
            format!("Your notes ({}): {}.", titles.len(), titles.join(", "))
        }
    } else if let Some(saved) = value.get("saved") {
        format!(
            "Saved the note “{}”.",
            saved["title"].as_str().unwrap_or("Untitled note")
        )
    } else if let Some(answers) = value.get("answers").and_then(Value::as_array) {
        let picked = answers
            .first()
            .and_then(|answer| answer["selected"][0].as_str())
            .unwrap_or("no preference");
        format!("Understood: {picked}.")
    } else {
        "Done.".to_owned()
    };

    // Stream the reply in two deltas so the block-scoped streaming is visible in the UI.
    let mid = reply.chars().count() / 2;
    let head: String = reply.chars().take(mid).collect();
    let tail: String = reply.chars().skip(mid).collect();
    vec![
        text_chunk(&head),
        text_chunk(&tail),
        finish_chunk_with_usage("stop", PROMPT_TOKENS, COMPLETION_TOKENS),
    ]
}
