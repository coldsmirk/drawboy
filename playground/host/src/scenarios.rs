//! The scenario library: the whole protocol surface, one dispatchable case per state a human
//! needs to see.
//!
//! **The host↔app scenario-selection contract** (two parts, both deliberate):
//!
//! 1. **Discovery** — the app fetches `GET /playground/scenarios` for the catalog (id + label +
//!    description + a `hint` telling the operator what to do, e.g. "approve the card"). The host
//!    is the single source of truth; the picker is never a hardcoded client list.
//! 2. **Selection** — the app sends the chosen id on each chat request as
//!    `context.scenario = "<id>"`. The playground [`Host::context_document`](crate) renders a
//!    machine-readable marker line (`drawboy-playground-scenario: <id>`) into the context block
//!    (data, not instructions); this mock director scans the incoming request messages for that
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
        hint: "Send anything; expand 「思考过程 / Reasoning」.",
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
        hint: "Answer all three (try 「其他 / Other」 for free text), then submit.",
    },
    ScenarioMeta {
        id: "data",
        label: "Data extension frames",
        description: "A tool emits `data` frames (sources + a custom `metrics` type).",
        hint: "Send anything; watch for the sources list and the custom metrics card.",
    },
    ScenarioMeta {
        id: "memory",
        label: "Durable memory (remember / forget)",
        description: "The built-in memory tools: one send stores a preference, the next retires it by the injected id.",
        hint: "Send twice; the second turn reads the entry id from the injected <operator_memory> block.",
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
                "content": "【摘要】这是 playground 压缩场景生成的对话摘要，用于验证压缩帧与折叠标记。",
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
        "这是一段普通的流式回复，用于验证 text_start / text_delta / text_end 与基础渲染。",
    );
    chunks.push(finish_chunk_with_usage("stop", 3_000, 80));
    chunks
}

fn reasoning() -> Vec<Value> {
    vec![
        // A long opening think, streamed line by line: enough text to overflow the live
        // reasoning window so its height cap and tail-follow are visible in the UI.
        reasoning_chunk("先分析问题的约束条件，"),
        reasoning_chunk("再确认没有更简单的做法。\n"),
        reasoning_chunk("逐条核对：\n"),
        reasoning_chunk("1. 输入的来源与格式是否已经固定；\n"),
        reasoning_chunk("2. 失败路径有没有被吞掉，错误要能显式暴露；\n"),
        reasoning_chunk("3. 边界情况——空列表、超长标题、重复项——分别落在哪个分支；\n"),
        reasoning_chunk("4. 现有工具是否已覆盖，避免重复造轮子；\n"),
        reasoning_chunk("5. 改动面最小的方案是什么，能不能一步到位。\n"),
        reasoning_chunk("结论倾向：按最小改动执行，其余记为后续项。"),
        text_chunk("先给结论：可以这样做。"),
        reasoning_chunk("补充一个边界情况的考量。"),
        text_chunk("具体步骤见下方说明。"),
        finish_chunk_with_usage("stop", 4_200, 160),
    ]
}

fn read_tool(phase: usize, call_id: &str) -> Vec<Value> {
    if phase == 0 {
        return vec![
            reasoning_chunk("先看看现有的笔记。"),
            tool_call_chunk("list_notes", call_id, "{}"),
            finish_chunk("tool_calls"),
        ];
    }
    let mut chunks = streamed_text("已读取笔记列表，结果见上面那一行。");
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
            let mut chunks =
                streamed_text("两轮工具调用完成（列表 + 统计），每轮都是独立的 step。");
            chunks.push(finish_chunk_with_usage("stop", 5_000, 90));
            chunks
        }
    }
}

/// A run of reads over two rounds, reasoning between them: two searches at once, then the list.
fn look(phase: usize, call_id: &str) -> Vec<Value> {
    match phase {
        0 => vec![
            reasoning_chunk("先按两个关键词找。"),
            tool_call_parts(
                0,
                Some(&format!("{call_id}_a")),
                Some("find_notes"),
                r#"{"query":"牛奶"}"#,
            ),
            tool_call_parts(
                1,
                Some(&format!("{call_id}_b")),
                Some("find_notes"),
                r#"{"query":"周报"}"#,
            ),
            finish_chunk("tool_calls"),
        ],
        2 => vec![
            reasoning_chunk("再看一遍全部笔记，免得漏掉。"),
            tool_call_chunk("list_notes", call_id, "{}"),
            finish_chunk("tool_calls"),
        ],
        _ => {
            let mut chunks =
                streamed_text("查完了：先按关键词找了两次，又看了一遍列表。过程收在上面那一行里。");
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
        return save("买牛奶");
    }
    let result = last_tool_result(messages).unwrap_or_default();
    if let Some(words) = result["user_said"].as_str() {
        return save(words);
    }
    let reply = match result["saved"]["title"].as_str() {
        Some(title) => format!("已保存笔记「{title}」。"),
        None => "好的，没有保存，也没有做任何更改。".to_owned(),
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
                "{index}. 整理笔记前先核对第 {index} 项，确认标题、日期和归属都没有问题。\n"
            ))
        })
        .collect();
    chunks.push(tool_call_chunk(
        "save_note",
        call_id,
        r#"{"title":"整理清单"}"#,
    ));
    chunks.push(finish_chunk("tool_calls"));
    chunks
}

fn asked_again() -> Vec<Value> {
    let mut chunks = streamed_text("上一次模型服务繁忙，这次重新提问后得到了回答。");
    chunks.push(finish_chunk_with_usage("stop", 3_200, 45));
    chunks
}

fn approval(phase: usize, messages: &[Value], call_id: &str) -> Vec<Value> {
    if phase == 0 {
        return vec![
            reasoning_chunk("这是一次写操作，需要用户在卡片上确认。"),
            tool_call_chunk("save_note", call_id, r#"{"title":"买牛奶"}"#),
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
        "好的，你拒绝了保存，没有做任何更改。"
    } else {
        "已保存笔记「买牛奶」。"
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
    let mut chunks = streamed_text("同步失败了（工具返回了 error 值），原因见上面那一行。");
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
                    "question": "选一种整理方式（单选）：",
                    "options": [
                        { "label": "按时间归档", "description": "最近的排在最前" },
                        { "label": "按主题分组", "description": "同主题放在一起" },
                    ],
                    "multi_select": false,
                },
                {
                    "question": "需要哪些提醒（多选）：",
                    "options": [
                        { "label": "到期提醒" },
                        { "label": "每日汇总" },
                        { "label": "协作变更" },
                    ],
                    "multi_select": true,
                },
                {
                    "question": "给这个空间起个名字（自由输入）：",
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
    let mut chunks = streamed_text("收到你的选择，已按此设置（展开上面那一行可以看到答案）。");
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
    let mut chunks =
        streamed_text("检索完成：来源列表用内置 sources 渲染器，指标卡片用自定义 metrics 渲染器。");
    chunks.push(finish_chunk_with_usage("stop", 4_000, 75));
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
            // <operator_memory> block carries (which is where a real model would read it).
            Some(id) => vec![
                reasoning_chunk("上一条记忆还在，这次演示 forget_memory。"),
                tool_call_chunk("forget_memory", call_id, &json!({ "id": id }).to_string()),
                finish_chunk("tool_calls"),
            ],
            None => vec![
                reasoning_chunk("把这条偏好写入持久记忆。"),
                tool_call_chunk(
                    "remember",
                    call_id,
                    &json!({
                        "content": "用户偏好：回复保持简洁，先给结论再给理由。",
                        "kind": "preference",
                        "scope": "platform",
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
            "已写入一条持久记忆。从下一轮起它会作为 <operator_memory> 注入；再发送一次将演示 forget_memory。"
        }
        Some(value) if value.get("forgotten").is_some() => {
            "已遗忘该条目——软禁用而非删除，操作员可通过管理 API 恢复或清除。再发送一次会重新记住它。"
        }
        _ => "记忆操作返回了错误。",
    };
    let mut chunks = streamed_text(reply);
    chunks.push(finish_chunk_with_usage("stop", 4_100, 85));
    chunks
}

fn compaction() -> Vec<Value> {
    // Report occupancy past the fold threshold (the window less the reply reserve — ~983k of the
    // 1M window) so the turn folds what precedes this exchange and streams compaction_start /
    // compaction_end with the memo, then a fresh usage frame.
    let mut chunks = streamed_text("这一回合会触发上下文压缩：结束后较早的对话被折叠为摘要。");
    chunks.push(finish_chunk_with_usage("stop", 990_000, 2_000));
    chunks
}

fn slow() -> Vec<Value> {
    let mut chunks: Vec<Value> = (1..=40)
        .map(|index| text_chunk(&format!("第 {index} 段缓慢流出的内容；")))
        .collect();
    chunks.push(finish_chunk_with_usage("stop", 3_900, 400));
    chunks
}

fn retried() -> Vec<Value> {
    let mut chunks = streamed_text("第一次请求遇到了 503，重试后成功返回了这段回复。");
    chunks.push(finish_chunk_with_usage("stop", 3_100, 40));
    chunks
}

fn truncated() -> Vec<Value> {
    let mut chunks =
        streamed_text("这段回复写到一半就达到了输出上限，于是在这里被截断，后面的内容");
    chunks.push(finish_chunk_with_usage("length", 3_300, 4_096));
    chunks
}

/// Rich prose for the renderer: every markdown feature the kit handles, including the ones its
/// URL policy constrains (a link opens in a new tab; a remote image renders as a link).
const MARKDOWN: &str = r#"## 富文本渲染

一段带 **加粗**、*斜体*、`行内代码` 和[外部链接](https://example.com/docs)的文字；参考式链接见[协议文档][protocol]。

| 场景 | 渲染方式 |
| --- | --- |
| 表格 | 在 ScrollArea 内横向平移 |
| 公式 | KaTeX 按需加载 |
| 图表 | mermaid 按需加载，随消息挂载渲染 |

费用在 $5 到 $10 之间（单个美元符号是货币，不是公式）；行内公式 $$E = mc^2$$，块级公式：

$$
\int_0^1 x^2 \, dx = \frac{1}{3}
$$

```mermaid
graph LR
  用户 --> 助手
  助手 --> 工具
  工具 --> 助手
```

```html
<button onclick="this.textContent = '已点击：脚本在沙箱里运行'">点我</button>
<p style="color: teal">这段 HTML 在无网络权限的沙箱 iframe 中预览。</p>
```

![远程图片默认不加载](https://example.com/chart.png)

```rust
fn main() {
    println!("代码块在流式结束后才高亮一次");
}
```

[protocol]: https://example.com/protocol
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
    let mut chunks = streamed_text("这一回合上报了较高的用量，用于验证上下文仪表的进度与配色。");
    chunks.push(finish_chunk_with_usage("stop", used, 500));
    chunks
}
