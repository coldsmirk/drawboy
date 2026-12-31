//! The scenario library: the whole protocol surface, one dispatchable case per state a human
//! needs to see.
//!
//! **The host↔app scenario-selection contract** (two parts, both deliberate):
//!
//! 1. **Discovery** — the app fetches `GET /playground/scenarios` for the catalog (id + label +
//!    description + a `hint` telling the operator what to do, e.g. "approve the card"). The host
//!    is the single source of truth; the picker is never a hardcoded client list.
//! 2. **Selection** — the app sends the chosen id on each chat request as
//!    `context.scenario = "<id>"`. The playground's host writes a machine-readable marker line
//!    (`drawboy-playground-scenario: <id>`) into the turn's context document (data, not
//!    instructions); this mock director scans the incoming request messages for that
//!    marker and dispatches. Each turn carries its own scenario, so switching the picker affects
//!    only the *next* turn — no shared server state, no races.
//!
//! The director is an OpenAI-compatible endpoint that sees the full message list on every call
//! and derives the turn *phase* (how many tool results already trail the last user message) to
//! know which round it is producing — stateless, but for the one thing a retry needs: the
//! `retry` scenario remembers which requests it has already failed once. Non-streaming requests
//! are the compaction summarizer's call and get a JSON completion.

use std::collections::HashSet;
use std::convert::Infallible;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use drawboy::mock::{
    finish_chunk, finish_chunk_with_usage, reasoning_chunk, sse, text_chunk, tool_call_chunk,
    tool_call_parts,
};
use futures::StreamExt;
use serde_json::{Value, json};

/// The marker the playground host writes into the context document and the director scans for.
pub const SCENARIO_MARKER: &str = "drawboy-playground-scenario:";

/// One catalog entry: what the picker shows and what the operator should do to see the state.
struct ScenarioMeta {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    hint: &'static str,
}

const CATALOG: &[ScenarioMeta] = &[
    ScenarioMeta {
        id: "plain",
        label: "Plain streaming text",
        description: "One text block, streamed in several deltas — the baseline.",
        hint: "Send anything.",
    },
    ScenarioMeta {
        id: "reasoning",
        label: "Reasoning + text interleave",
        description: "Multiple reasoning blocks interleaved with reply text.",
        hint: "Send anything; expand the reasoning.",
    },
    ScenarioMeta {
        id: "read",
        label: "Read tool",
        description: "A single read tool round (list_notes), then a summary.",
        hint: "Send anything.",
    },
    ScenarioMeta {
        id: "multi_tool",
        label: "Multi-step tool rounds",
        description: "Two tool rounds (list_notes → note_stats) with step markers, then text.",
        hint: "Send anything; each round is its own step.",
    },
    ScenarioMeta {
        id: "look",
        label: "A run of calls, in one line",
        description: "Several reads with the reasoning between them (find_notes twice in one round, then list_notes): one activity line — what it is doing, then what it did.",
        hint: "Send anything; read the line while it runs, then open it.",
    },
    ScenarioMeta {
        id: "approve",
        label: "Approval — approve path",
        description: "An approval-gated write (save_note); approving executes it.",
        hint: "Approve the card.",
    },
    ScenarioMeta {
        id: "deny",
        label: "Approval — deny path",
        description: "An approval-gated write; denying yields output_denied.",
        hint: "Deny the card.",
    },
    ScenarioMeta {
        id: "amend",
        label: "Approval — declined in words",
        description: "An approval answered from the composer: the call is declined with the words, the same turn reads them, and asks anew with the title they give.",
        hint: "While the card waits, type a title in the box and send it; then approve the second card.",
    },
    ScenarioMeta {
        id: "wait",
        label: "Approval — a card out of view",
        description: "A long answer, then a card at its call: scrolled away from, the card keeps its place and the way back to it says that it waits.",
        hint: "Scroll up while the card waits, then press the button that names it.",
    },
    ScenarioMeta {
        id: "fail",
        label: "Tool failure (output_error)",
        description: "An approval-gated tool that errors after approval (sync_remote).",
        hint: "Approve the card; the tool returns an error value.",
    },
    ScenarioMeta {
        id: "abort",
        label: "Abort — tool timeout",
        description: "A state-changing tool that hangs: it runs out its budget and the runtime aborts the turn (abort: tool_timeout). A cancel never cuts a running side effect in half, so Stop waits for the budget too.",
        hint: "Send anything, then wait ~3s.",
    },
    ScenarioMeta {
        id: "slow",
        label: "Slow reply — stop it",
        description: "A long reply streamed slowly; Stop cancels it mid-stream (abort: cancelled) and keeps what streamed.",
        hint: "Send anything, then press Stop while it streams.",
    },
    ScenarioMeta {
        id: "retry",
        label: "Retry — transient provider failure",
        description: "The provider answers 503 once; the turn shows the retry, waits, and succeeds.",
        hint: "Send anything; watch the retry notice, then the reply.",
    },
    ScenarioMeta {
        id: "provider_error",
        label: "Provider error",
        description: "The provider refuses the request (401); the turn fails with an error part.",
        hint: "Send anything.",
    },
    ScenarioMeta {
        id: "ask_again",
        label: "Failed turn, asked again",
        description: "The provider is overloaded past every retry, once; the question asked again from the failure's line is answered.",
        hint: "Send anything, wait for the failure, then ask again from its line.",
    },
    ScenarioMeta {
        id: "truncated",
        label: "Truncated reply (length)",
        description: "The reply stops at the output limit (finish: length) and says so.",
        hint: "Send anything.",
    },
    ScenarioMeta {
        id: "markdown",
        label: "Rich markdown",
        description: "Tables, links, math, a mermaid diagram, an HTML preview, and a remote image the URL policy keeps from loading.",
        hint: "Send anything; try the diagram and the HTML preview.",
    },
    ScenarioMeta {
        id: "ask",
        label: "ask_question — all variants",
        description: "One card with single-select, multi-select, and free-text-only questions.",
        hint: "Answer all three (try Other for free text), then submit.",
    },
    ScenarioMeta {
        id: "data",
        label: "Data extension frames",
        description: "A tool emits `data` frames (sources + a custom `metrics` type).",
        hint: "Send anything; watch for the sources list and the custom metrics card.",
    },
    ScenarioMeta {
        id: "draw",
        label: "A tool that answers with an image",
        description: "A tool gives a picture beside its value (draw_notes): the model sees it, and the call's line opens onto it.",
        hint: "Send anything; open the call's line, then the picture.",
    },
    ScenarioMeta {
        id: "memory",
        label: "Durable memory (remember / forget)",
        description: "The built-in memory tools: one send stores a preference, the next retires it by the injected id.",
        hint: "Send twice; the second turn reads the entry id from the injected <memory> block.",
    },
    ScenarioMeta {
        id: "compaction",
        label: "Compaction",
        description: "Reports high usage; the post-turn fold compacts and inserts a seam.",
        hint: "Send once (folds this exchange), then again to see content below the seam.",
    },
    ScenarioMeta {
        id: "usage",
        label: "Usage-gauge progression",
        description: "Escalating reported usage across sends (calm → warm tones).",
        hint: "Send several times; watch the gauge ring climb.",
    },
];

/// The picker catalog as JSON (`GET /playground/scenarios`).
pub fn catalog_json() -> Value {
    Value::Array(
        CATALOG
            .iter()
            .map(|meta| {
                json!({
                    "id": meta.id,
                    "label": meta.label,
                    "description": meta.description,
                    "hint": meta.hint,
                })
            })
            .collect(),
    )
}

/// The mock provider endpoint. Non-streaming requests (the compaction summarizer) get a JSON
/// completion; streaming requests dispatch to the selected scenario at the current phase.
pub async fn completions(Json(body): Json<Value>) -> axum::response::Response {
    if body.get("stream").and_then(Value::as_bool) != Some(true) {
        return summarizer_completion();
    }

    let messages = body["messages"].as_array().cloned().unwrap_or_default();
    let scenario = selected_scenario(&body);
    let phase = phase_of(&messages);
    // Unique per request within a conversation (the history only grows) — real providers mint
    // unique call ids and the transcript keys tool results by them.
    let call_id = format!("call_{}", messages.len());

    if let Some(failure) = scripted_failure(scenario, &messages) {
        return failure;
    }
    if scenario == "slow" {
        return slow_stream(slow());
    }
    let chunks = respond(scenario, phase, &messages, &call_id);
    let drawboy::mock::ScriptedResponse::Sse(payload) = sse(&chunks) else {
        unreachable!("sse always builds an Sse response");
    };
    ([("content-type", "text/event-stream")], payload).into_response()
}

/// The compaction summarizer's non-streaming answer: a JSON chat completion the rig client
/// parses as a plain (non-streamed) response.
fn summarizer_completion() -> axum::response::Response {
    Json(json!({
        "id": "summary", "object": "chat.completion", "created": 1, "model": "playground",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "The user tried out the playground: they sent a few messages, and the assistant answered each with a short scripted reply.",
            },
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": 400, "completion_tokens": 60, "total_tokens": 460,
            "prompt_cache_hit_tokens": 0, "prompt_cache_miss_tokens": 400,
        },
    }))
    .into_response()
}

/// The scenario id carried by this turn's request. The marker rides the context document, which
/// drawboy attaches to the turn's user message in every round's request; scanning the whole
/// serialized body finds it at any phase. `plain` when absent or unknown.
fn selected_scenario(body: &Value) -> &'static str {
    let haystack = body.to_string();
    let Some(index) = haystack.find(SCENARIO_MARKER) else {
        return "plain";
    };
    let rest = haystack[index + SCENARIO_MARKER.len()..].trim_start();
    let id: String = rest
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
        .collect();
    CATALOG
        .iter()
        .find(|meta| meta.id == id)
        .map(|meta| meta.id)
        .unwrap_or("plain")
}

/// How many tool results already trail the last user message — the turn's round index. Phase 0
/// is the first response to the user; each completed tool round bumps it by one.
fn phase_of(messages: &[Value]) -> usize {
    let last_user = messages
        .iter()
        .rposition(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .unwrap_or(0);
    messages[last_user..]
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        .count()
}

/// How many plain user turns this conversation holds — the send counter the usage scenario
/// escalates against.
fn user_turns(messages: &[Value]) -> usize {
    messages
        .iter()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .count()
        .max(1)
}

/// The most recent tool result's parsed content, for phase-1 branching (approve vs deny vs
/// fail).
fn last_tool_result(messages: &[Value]) -> Option<Value> {
    messages
        .iter()
        .rev()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        .and_then(|message| message.get("content").and_then(Value::as_str))
        .and_then(|content| serde_json::from_str::<Value>(content).ok())
}

/// Split a reply into two deltas so the streaming is visible in the UI.
fn streamed_text(reply: &str) -> Vec<Value> {
    let mid = reply.chars().count().div_ceil(2);
    let head: String = reply.chars().take(mid).collect();
    let tail: String = reply.chars().skip(mid).collect();
    if tail.is_empty() {
        vec![text_chunk(&head)]
    } else {
        vec![text_chunk(&head), text_chunk(&tail)]
    }
}

/// The pause between a slow stream's chunks.
const SLOW_CHUNK: Duration = Duration::from_millis(250);

/// `chunks` as an SSE body that trickles in — time enough to press Stop mid-reply.
fn slow_stream(chunks: Vec<Value>) -> axum::response::Response {
    let events = chunks
        .into_iter()
        .map(|chunk| format!("data: {chunk}\n\n"))
        .chain(std::iter::once("data: [DONE]\n\n".to_owned()));
    let body = futures::stream::iter(events).then(|event| async move {
        tokio::time::sleep(SLOW_CHUNK).await;
        Ok::<_, Infallible>(event)
    });
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(body),
    )
        .into_response()
}

/// Requests the `retry` scenario has failed once, by fingerprint — so the retry succeeds.
static FAILED_ONCE: LazyLock<Mutex<HashSet<u64>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn overloaded() -> axum::response::Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "error": {
            "message": "The server is overloaded (the playground's scripted hiccup)",
            "type": "server_error",
        } })),
    )
        .into_response()
}

/// Whether the turn just before this one failed: the note drawboy leaves the model of it is the
/// latest thing said before the user's message.
fn asked_before(messages: &[Value]) -> bool {
    messages
        .iter()
        .rev()
        .find(|message| message["role"] == "assistant")
        .and_then(|message| message["content"].as_str())
        .is_some_and(|content| content.contains("the model call failed"))
}

/// The HTTP failure a scenario scripts instead of a stream: `provider_error` always refuses;
/// `retry` fails each distinct request once, then lets it through; `ask_again` fails a turn past
/// every retry, and lets the one after it through.
fn scripted_failure(scenario: &str, messages: &[Value]) -> Option<axum::response::Response> {
    match scenario {
        "provider_error" => Some(
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": {
                    "message": "Authentication Fails (the playground's scripted refusal)",
                    "type": "authentication_error",
                } })),
            )
                .into_response(),
        ),
        "ask_again" => (!asked_before(messages)).then(overloaded),
        "retry" => {
            let mut hasher = DefaultHasher::new();
            Value::Array(messages.to_vec())
                .to_string()
                .hash(&mut hasher);
            let first_attempt = FAILED_ONCE
                .lock()
                .expect("the retry ledger is never poisoned")
                .insert(hasher.finish());
            first_attempt.then(overloaded)
        }
        _ => None,
    }
}

/// Produce the chunks for `scenario` at `phase`.
fn respond(scenario: &str, phase: usize, messages: &[Value], call_id: &str) -> Vec<Value> {
    match scenario {
        "reasoning" => reasoning(),
        "read" => read_tool(phase, call_id),
        "look" => look(phase, call_id),
        "multi_tool" => multi_tool(phase, call_id),
        "approve" | "deny" => approval(phase, messages, call_id),
        "amend" => amend(phase, messages, call_id),
        "wait" => wait(phase, messages, call_id),
        "fail" => failure(phase, call_id),
        "abort" => abort(call_id),
        "ask" => ask(phase, call_id),
        "data" => data(phase, call_id),
        "draw" => draw(phase, call_id),
        "memory" => memory(phase, messages, call_id),
        "compaction" => compaction(),
        "usage" => usage(messages),
        "retry" => retried(),
        "ask_again" => asked_again(),
        "truncated" => truncated(),
        "markdown" => markdown(),
        // "plain" and anything unknown.
        _ => plain(),
    }
}

fn plain() -> Vec<Value> {
    let mut chunks = streamed_text(
        "A plain reply, streamed in pieces: text_start, text_delta, text_end, and nothing else.",
    );
    chunks.push(finish_chunk_with_usage("stop", 3_000, 80));
    chunks
}

fn reasoning() -> Vec<Value> {
    vec![
        // A long opening think, streamed line by line: enough text to overflow the live
        // reasoning window so its height cap and tail-follow are visible in the UI.
        reasoning_chunk("Start with what the question holds fixed, "),
        reasoning_chunk("then make sure there is no simpler way.\n"),
        reasoning_chunk("Point by point:\n"),
        reasoning_chunk("1. Where does the input come from, and is its format settled?\n"),
        reasoning_chunk("2. Is any failure swallowed? An error has to show itself.\n"),
        reasoning_chunk(
            "3. Which branch takes the edge cases: an empty list, a very long title, a duplicate?\n",
        ),
        reasoning_chunk("4. Does a tool at hand do this already?\n"),
        reasoning_chunk("5. What is the smallest change that does it whole?\n"),
        reasoning_chunk("Leaning towards the small change, and noting the rest for later."),
        text_chunk("In short: yes, that works. "),
        reasoning_chunk("One edge case is worth a second look."),
        text_chunk("The steps follow."),
        finish_chunk_with_usage("stop", 4_200, 160),
    ]
}

fn read_tool(phase: usize, call_id: &str) -> Vec<Value> {
    if phase == 0 {
        return vec![
            reasoning_chunk("Look at the notes there are."),
            tool_call_chunk("list_notes", call_id, "{}"),
            finish_chunk("tool_calls"),
        ];
    }
    let mut chunks =
        streamed_text("I read the list of notes; what came back is in the line above.");
    chunks.push(finish_chunk_with_usage("stop", 3_500, 60));
    chunks
}

fn multi_tool(phase: usize, call_id: &str) -> Vec<Value> {
    match phase {
        0 => vec![
            tool_call_chunk("list_notes", call_id, "{}"),
            finish_chunk("tool_calls"),
        ],
        1 => vec![
            tool_call_chunk("note_stats", call_id, "{}"),
            finish_chunk("tool_calls"),
        ],
        _ => {
            let mut chunks = streamed_text(
                "Two rounds of calls: the list, then its statistics. Each round is a step of its own.",
            );
            chunks.push(finish_chunk_with_usage("stop", 5_000, 90));
            chunks
        }
    }
}

/// A run of reads over two rounds, reasoning between them: two searches at once, then the list.
fn look(phase: usize, call_id: &str) -> Vec<Value> {
    match phase {
        0 => vec![
            reasoning_chunk("Search by two words first."),
            tool_call_parts(
                0,
                Some(&format!("{call_id}_a")),
                Some("find_notes"),
                r#"{"query":"milk"}"#,
            ),
            tool_call_parts(
                1,
                Some(&format!("{call_id}_b")),
                Some("find_notes"),
                r#"{"query":"report"}"#,
            ),
            finish_chunk("tool_calls"),
        ],
        2 => vec![
            reasoning_chunk("Read the whole list too, so that nothing is missed."),
            tool_call_chunk("list_notes", call_id, "{}"),
            finish_chunk("tool_calls"),
        ],
        _ => {
            let mut chunks = streamed_text(
                "Done: two searches, then the whole list. What I did is folded into the line above.",
            );
            chunks.push(finish_chunk_with_usage("stop", 5_400, 90));
            chunks
        }
    }
}

/// The save the `amend` scenario asks for, under the title the user last gave it.
fn amend(phase: usize, messages: &[Value], call_id: &str) -> Vec<Value> {
    let save = |title: &str| {
        vec![
            tool_call_chunk("save_note", call_id, &json!({ "title": title }).to_string()),
            finish_chunk("tool_calls"),
        ]
    };
    if phase == 0 {
        return save("Buy milk");
    }
    let result = last_tool_result(messages).unwrap_or_default();
    if let Some(reason) = result["reason"].as_str() {
        return save(reason);
    }
    let reply = match result["saved"]["title"].as_str() {
        Some(title) => format!("Saved the note “{title}”."),
        None => "Nothing was saved, and nothing was changed.".to_owned(),
    };
    let mut chunks = streamed_text(&reply);
    chunks.push(finish_chunk_with_usage("stop", 3_700, 60));
    chunks
}

/// A long answer, then the approval: enough above the card to scroll it out of view.
fn wait(phase: usize, messages: &[Value], call_id: &str) -> Vec<Value> {
    if phase > 0 {
        return approval(phase, messages, call_id);
    }
    let mut chunks: Vec<Value> = (1..=24)
        .map(|index| {
            text_chunk(&format!(
                "{index}. Before the notes are sorted, check item {index}: its title, its date, and the folder it stands in.\n"
            ))
        })
        .collect();
    chunks.push(tool_call_chunk(
        "save_note",
        call_id,
        r#"{"title":"Sorting checklist"}"#,
    ));
    chunks.push(finish_chunk("tool_calls"));
    chunks
}

fn asked_again() -> Vec<Value> {
    let mut chunks =
        streamed_text("The model's service was busy the first time; asked again, it answered.");
    chunks.push(finish_chunk_with_usage("stop", 3_200, 45));
    chunks
}

fn approval(phase: usize, messages: &[Value], call_id: &str) -> Vec<Value> {
    if phase == 0 {
        return vec![
            reasoning_chunk("This changes something, so the user confirms it on a card."),
            tool_call_chunk("save_note", call_id, r#"{"title":"Buy milk"}"#),
            finish_chunk("tool_calls"),
        ];
    }
    // A declined approval reads as an error value saying so.
    let denied = last_tool_result(messages)
        .and_then(|value| {
            value["error"]
                .as_str()
                .map(|error| error.contains("declined"))
        })
        .unwrap_or(false);
    let reply = if denied {
        "You declined, so nothing was saved."
    } else {
        "Saved the note “Buy milk”."
    };
    let mut chunks = streamed_text(reply);
    chunks.push(finish_chunk_with_usage("stop", 3_600, 50));
    chunks
}

fn failure(phase: usize, call_id: &str) -> Vec<Value> {
    if phase == 0 {
        return vec![
            tool_call_chunk("sync_remote", call_id, r#"{"target":"backup"}"#),
            finish_chunk("tool_calls"),
        ];
    }
    let mut chunks = streamed_text(
        "The sync failed: the tool answered with an error, which the line above tells.",
    );
    chunks.push(finish_chunk_with_usage("stop", 3_400, 55));
    chunks
}

fn abort(call_id: &str) -> Vec<Value> {
    // The stall tool (state-changing) hangs; the host's short tool-runtime budget leaves its
    // effect unknown and aborts the turn (tool_timeout). The director is never called again, so
    // there is no phase-1 branch.
    vec![
        tool_call_chunk("stall", call_id, "{}"),
        finish_chunk("tool_calls"),
    ]
}

fn ask(phase: usize, call_id: &str) -> Vec<Value> {
    if phase == 0 {
        let questions = json!({
            "questions": [
                {
                    "question": "How should the notes be sorted? (pick one)",
                    "options": [
                        { "label": "By date", "description": "The latest first" },
                        { "label": "By topic", "description": "Notes on one topic together" },
                    ],
                    "multi_select": false,
                },
                {
                    "question": "Which reminders do you want? (pick any)",
                    "options": [
                        { "label": "When a note is due" },
                        { "label": "A daily summary" },
                        { "label": "When a shared file changes" },
                    ],
                    "multi_select": true,
                },
                {
                    "question": "What should this folder be called? (in your own words)",
                    "options": [],
                    "multi_select": false,
                },
            ]
        });
        return vec![
            tool_call_chunk("ask_question", call_id, &questions.to_string()),
            finish_chunk("tool_calls"),
        ];
    }
    let mut chunks =
        streamed_text("Set up as you chose. Open the line above to read your answers.");
    chunks.push(finish_chunk_with_usage("stop", 3_800, 70));
    chunks
}

fn data(phase: usize, call_id: &str) -> Vec<Value> {
    if phase == 0 {
        return vec![
            tool_call_chunk("web_search", call_id, r#"{"query":"drawboy protocol"}"#),
            finish_chunk("tool_calls"),
        ];
    }
    let mut chunks = streamed_text(
        "Search done: the sources are drawn by the built-in renderer, the metrics by the application's own.",
    );
    chunks.push(finish_chunk_with_usage("stop", 4_000, 75));
    chunks
}

fn draw(phase: usize, call_id: &str) -> Vec<Value> {
    if phase == 0 {
        return vec![
            tool_call_chunk("draw_notes", call_id, "{}"),
            finish_chunk("tool_calls"),
        ];
    }
    let mut chunks = streamed_text("The chart is drawn; the line above opens onto it.");
    chunks.push(finish_chunk_with_usage("stop", 3_600, 40));
    chunks
}

/// Every memory-tool outcome the conversation has seen: saved ids in order, forgotten ids as a
/// set — the stateless way to know whether an entry is still pending retirement.
fn memory_ids(messages: &[Value]) -> (Vec<String>, std::collections::HashSet<String>) {
    let mut saved = Vec::new();
    let mut forgotten = std::collections::HashSet::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let Some(content) = message.get("content").and_then(Value::as_str) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(content) else {
            continue;
        };
        if let Some(id) = value.pointer("/saved/id").and_then(Value::as_str) {
            saved.push(id.to_owned());
        }
        if let Some(id) = value.pointer("/forgotten/id").and_then(Value::as_str) {
            forgotten.insert(id.to_owned());
        }
    }
    (saved, forgotten)
}

fn memory(phase: usize, messages: &[Value], call_id: &str) -> Vec<Value> {
    let (saved, forgotten) = memory_ids(messages);
    let pending = saved.iter().rev().find(|id| !forgotten.contains(*id));
    if phase == 0 {
        return match pending {
            // An entry from an earlier send is still live: retire it by the id the injected
            // <memory> block carries (which is where a real model would read it).
            Some(id) => vec![
                reasoning_chunk("The last memory still stands; show forget_memory this time."),
                tool_call_chunk("forget_memory", call_id, &json!({ "id": id }).to_string()),
                finish_chunk("tool_calls"),
            ],
            None => vec![
                reasoning_chunk("Keep this preference in durable memory."),
                tool_call_chunk(
                    "remember",
                    call_id,
                    &json!({
                        "content": "The user prefers short replies: the conclusion first, then the reason.",
                        "kind": "preference",
                        "scope": "global",
                    })
                    .to_string(),
                ),
                finish_chunk("tool_calls"),
            ],
        };
    }
    let result = last_tool_result(messages);
    let reply = match result {
        Some(value) if value.get("saved").is_some() => {
            "One memory is kept. From the next turn on it rides in the <memory> block; send again to see forget_memory."
        }
        Some(value) if value.get("forgotten").is_some() => {
            "Forgotten: the entry is disabled rather than deleted, and an operator can restore it or clear it. Send again to remember it anew."
        }
        _ => "The memory tool answered with an error.",
    };
    let mut chunks = streamed_text(reply);
    chunks.push(finish_chunk_with_usage("stop", 4_100, 85));
    chunks
}

fn compaction() -> Vec<Value> {
    // Report occupancy past the fold threshold (the window less the reply reserve — ~983k of the
    // 1M window) so the turn folds what precedes this exchange and streams compaction_start /
    // compaction_end with the memo, then a fresh usage frame.
    let mut chunks = streamed_text(
        "This turn fills the context: once it ends, what came before is folded into a memo.",
    );
    chunks.push(finish_chunk_with_usage("stop", 990_000, 2_000));
    chunks
}

fn slow() -> Vec<Value> {
    let mut chunks: Vec<Value> = (1..=40)
        .map(|index| text_chunk(&format!("Piece {index} of a slow reply. ")))
        .collect();
    chunks.push(finish_chunk_with_usage("stop", 3_900, 400));
    chunks
}

fn retried() -> Vec<Value> {
    let mut chunks = streamed_text("The first request met a 503; the retry brought this reply.");
    chunks.push(finish_chunk_with_usage("stop", 3_100, 40));
    chunks
}

fn truncated() -> Vec<Value> {
    let mut chunks = streamed_text(
        "This reply reached the output limit halfway through, so it is cut off right here, and what would have",
    );
    chunks.push(finish_chunk_with_usage("length", 3_300, 4_096));
    chunks
}

/// Rich prose for the renderer: every markdown feature the kit handles, including the ones its
/// URL policy constrains (a link opens in a new tab; a remote image renders as a link) and a fence
/// the host hides, whose lines stand under the reply as buttons.
const MARKDOWN: &str = r#"## Rich text

Text with **bold**, *italics*, `inline code` and [a link](https://example.com/docs); a link by reference goes to
[the protocol][protocol].

| What | How it is drawn |
| --- | --- |
| A table | Scrolled sideways in an area of its own |
| A formula | By KaTeX, loaded when one is met |
| A diagram | By Mermaid, loaded when one is met |

Chinese puts no space beside a mark or after an address: **状态：**已批准，~~作废。~~改为草稿，详见 https://example.com/a，然后继续。

It costs between $5 and $10 (a single dollar sign is money, not a formula); inline, $$E = mc^2$$, and on its own:

$$
\int_0^1 x^2 \, dx = \frac{1}{3}
$$

```mermaid
graph LR
  User --> Assistant
  Assistant --> Tool
  Tool --> Assistant
```

```html
<button onclick="this.textContent = 'Pressed: the script ran in its sandbox'">Press me</button>
<p style="color: teal">This HTML is previewed in a sandboxed frame with no network.</p>
```

![A remote image is not loaded by default](https://example.com/chart.png)

```rust
fn main() {
    println!("highlighted once, when the stream has ended");
}
```

[protocol]: https://example.com/protocol

```next_questions
What does a sandboxed preview allow?
Why is the remote image a link?
```
"#;

fn markdown() -> Vec<Value> {
    // Many small deltas: the fences and the math visibly stream in before they settle.
    let characters: Vec<char> = MARKDOWN.chars().collect();
    let mut chunks: Vec<Value> = characters
        .chunks(48)
        .map(|piece| text_chunk(&piece.iter().collect::<String>()))
        .collect();
    chunks.push(finish_chunk_with_usage("stop", 5_200, 420));
    chunks
}

fn usage(messages: &[Value]) -> Vec<Value> {
    // Escalate reported usage per send, capped below the fold threshold so this stays a pure
    // gauge demo (calm → warm tones).
    let used = (180_000 * user_turns(messages) as u64).min(900_000);
    let mut chunks = streamed_text(
        "This turn reported a higher usage: watch the gauge climb and change its tone.",
    );
    chunks.push(finish_chunk_with_usage("stop", used, 500));
    chunks
}
