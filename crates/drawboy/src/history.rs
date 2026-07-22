//! The canonical conversation model and its derived views, over rig's provider-agnostic
//! [`Message`] type.
//!
//! A session's transcript is stored exactly as rig consumes and returns it (serde round-trip of
//! `Vec<Message>` into the host's history column) and is **append-only**: turns are never
//! dropped from it, so the UI's display model ([`crate::derive_ui_messages`]) always shows the
//! whole conversation. What the model reads is a separate per-request view assembled by
//! [`assemble_context`] — the compaction memo standing in for the folded past, then the live
//! tail with reasoning stripped and old images collapsed. One source of truth, two views.

use rig::message::{
    AssistantContent, DocumentSourceKind, Image, Message, MimeType, ReasoningContent,
    ToolResultContent, UserContent,
};
use serde_json::{Value, json};

use crate::lexicon::Lexicon;
use crate::think::{strip_reasoning_from_history, strip_think};

/// Assembled-context byte budget per request (image bytes counted at their flat token estimate,
/// not their base64 length — see [`budget_len`]). Crossing it folds the past into the compaction
/// memo ([`context_over_budget`] is the trigger) — the point is bounding the request body even
/// for models whose window a percentage threshold would never reach, not micro-managing tokens.
/// The stored transcript is deliberately unbounded: it is the audit record, not the request.
pub const HISTORY_BYTE_BUDGET: usize = 400_000;

/// Byte budget for a tool result's *display* summary. The model reads the full result over the
/// wire regardless — this bounds only the human-facing audit copy (the SSE frame and the
/// restored session render identically because both go through [`clip_summary`]), so the
/// transcript stays cheap to ship and to syntax-highlight. A result within budget is shown
/// verbatim; a larger one is clipped — structurally when it is JSON, so it stays valid and
/// keeps highlighting.
pub(crate) const SUMMARY_BUDGET: usize = 16 * 1024;

/// Flat token estimate for one inline image: counting base64 as text would claim hundreds of
/// thousands of tokens for what providers actually bill around ~1.1k.
const IMAGE_TOKEN_ESTIMATE: u64 = 1_100;

/// Bytes-per-token divisor of the local usage estimate. JSON-serialized English runs ~4 bytes a
/// token and UTF-8 Chinese lands nearby; close enough for a gauge that the provider's reported
/// numbers overwrite after every turn.
const ESTIMATE_BYTES_PER_TOKEN: u64 = 4;

/// How many inline images the rolling history keeps. Older ones collapse to a text placeholder —
/// image bytes dwarf everything else in the request body, and a many-turns-old screenshot has
/// almost always served its purpose.
const MAX_HISTORY_IMAGES: usize = 4;

/// What an image pruned from history is replaced with (model-facing, hence English).
const PRUNED_IMAGE_PLACEHOLDER: &str = "[image removed to keep the conversation within limits]";

/// How many of the newest plain-user exchanges keep their tool results verbatim in the
/// assembled context. Results from older exchanges have been consumed — their conclusions live
/// in the assistant's replies (and, once folded, the compaction memo) — so the oversized ones
/// collapse to [`STALE_RESULT_PLACEHOLDER`]. Two exchanges, not one: the previous exchange's
/// evidence routinely carries into a follow-up question.
const MAX_FRESH_TOOL_EXCHANGES: usize = 2;

/// Only results larger than this collapse when stale. Small results (an ok, a count, a short
/// verdict) cost nearly nothing to keep and read better inline than a placeholder.
const STALE_RESULT_FLOOR_BYTES: usize = 600;

/// What a stale oversized tool result is replaced with in the assembled context (JSON-shaped,
/// no top-level `error` key — an elision is not a failure, and must not read as one). The
/// transcript keeps the full result; only what the model re-reads shrinks. The wording points
/// the model back at the conversation for the conclusions (a read tool may be re-run for the
/// raw data if truly needed) without inviting a blind re-run of a side-effecting tool.
const STALE_RESULT_PLACEHOLDER: &str = r#"{"elided":"an earlier tool result was trimmed from the request context to save space (the full result is preserved in the record). The conclusions drawn from it are already in this conversation — rely on those; only if you genuinely need the raw data again, re-run a read-only tool to fetch it."}"#;

/// A session title from a first user message: the first line, at most 30 characters, or the
/// lexicon's default when there is nothing to take.
pub fn derive_title(text: &str, lexicon: &Lexicon) -> String {
    let first_line = text.lines().next().unwrap_or_default().trim();
    let mut title: String = first_line.chars().take(30).collect();
    if title.is_empty() {
        title = lexicon.default_session_title.clone();
    }
    title
}

/// Parse a stored history value back into rig messages. A malformed row (only this code writes
/// the column, so anything else is corruption) is logged and treated as empty rather than
/// wedging the session forever.
pub fn parse_history(stored: &Value) -> Vec<Message> {
    match serde_json::from_value::<Vec<Message>>(stored.clone()) {
        Ok(history) => history,
        Err(error) => {
            tracing::error!(%error, "assistant session history failed to parse; starting empty");
            Vec::new()
        }
    }
}

/// Serialize a history for persistence.
pub fn history_value(history: &[Message]) -> Value {
    serde_json::to_value(history).unwrap_or_else(|error| {
        tracing::error!(%error, "assistant history failed to serialize; persisting empty");
        json!([])
    })
}

/// Assemble the per-request model context from the stored transcript: the compaction memo (when
/// one exists) as the summary preamble ([`build_compacted_history`]), then the live tail — with
/// reasoning stripped (it costs tokens and never feeds back), all but the newest
/// [`MAX_HISTORY_IMAGES`] images collapsed to placeholders, and oversized tool results older
/// than the newest [`MAX_FRESH_TOOL_EXCHANGES`] exchanges elided. Pure over the stored data:
/// the transcript itself is never mutated, so the display keeps every turn verbatim.
pub fn assemble_context(
    summary: Option<&str>,
    tail: &[Message],
    lexicon: &Lexicon,
) -> Vec<Message> {
    let mut assembled = match summary {
        Some(summary) => build_compacted_history(summary, tail.to_vec(), lexicon),
        None => tail.to_vec(),
    };
    strip_reasoning_from_history(&mut assembled);
    prune_old_images(&mut assembled);
    prune_stale_tool_results(&mut assembled);
    assembled
}

/// Whether an assembled context exceeds [`HISTORY_BYTE_BUDGET`] — the byte-side fold trigger.
pub fn context_over_budget(context: &[Message]) -> bool {
    budget_len_total(context) > HISTORY_BYTE_BUDGET
}

/// Where a context slice would have to start to fit `budget` — the oldest-first drop loop as a
/// pure cut computation, used as the compaction fallback when the summarizer fails (bytes;
/// images count at their flat estimate).
///
/// A valid cut point starts the remainder at a *plain* user message — one carrying no tool
/// results, since a `tool_result` without its `tool_use` sibling is rejected by every provider.
/// The most recent exchange is always kept, over budget or not; 0 means everything fits.
pub fn truncate_start(history: &[Message], budget: usize) -> usize {
    let mut start = 0;
    while budget_len_total(&history[start..]) > budget {
        let Some(cut) = history[start..]
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, message)| is_plain_user_text(message))
            .map(|(index, _)| start + index)
        else {
            return start;
        };
        start = cut;
    }
    start
}

/// Collapse every inline image except the newest [`MAX_HISTORY_IMAGES`] into a text placeholder.
fn prune_old_images(history: &mut [Message]) {
    let mut kept = 0usize;
    for message in history.iter_mut().rev() {
        let Message::User { content } = message else {
            continue;
        };
        if !content
            .iter()
            .any(|item| matches!(item, UserContent::Image(_)))
        {
            continue;
        }
        let items: Vec<UserContent> = content
            .iter()
            .cloned()
            .map(|item| {
                if let UserContent::Image(_) = item {
                    if kept < MAX_HISTORY_IMAGES {
                        kept += 1;
                        item
                    } else {
                        UserContent::text(PRUNED_IMAGE_PLACEHOLDER)
                    }
                } else {
                    item
                }
            })
            .collect();
        if let Ok(rebuilt) = rig::OneOrMany::many(items) {
            *content = rebuilt;
        }
    }
}

/// Collapse oversized tool results outside the newest [`MAX_FRESH_TOOL_EXCHANGES`] exchanges
/// into [`STALE_RESULT_PLACEHOLDER`] — the context-editing half of assembly (the image pruning
/// above is the other), keeping debug-heavy sessions lean *before* the compaction thresholds
/// ever fire. The `tool_use`/`tool_result` pairing survives (only the result's content is
/// replaced), so strict providers stay happy; results at or under
/// [`STALE_RESULT_FLOOR_BYTES`] are kept — eliding a two-line verdict saves nothing.
///
/// Exposed (`pub`) so the compaction fallback can measure a truncation cut against the SAME
/// pruned view the model is actually sent — a cut computed on the un-pruned tail would over-drop
/// recent history. It never changes the message count, so a cut index computed on the pruned
/// copy maps back onto the original tail unchanged.
pub fn prune_stale_tool_results(history: &mut [Message]) {
    // The cutoff: the index of the MAX_FRESH_TOOL_EXCHANGES-th plain user message from the
    // end. Everything from there on is "fresh" and keeps its results verbatim.
    let mut seen = 0usize;
    let mut cutoff = 0usize;
    for (index, message) in history.iter().enumerate().rev() {
        if is_plain_user_text(message) {
            seen += 1;
            if seen >= MAX_FRESH_TOOL_EXCHANGES {
                cutoff = index;
                break;
            }
        }
    }
    for message in &mut history[..cutoff] {
        let Message::User { content } = message else {
            continue;
        };
        if !content
            .iter()
            .any(|item| matches!(item, UserContent::ToolResult(_)))
        {
            continue;
        }
        let items: Vec<UserContent> = content
            .iter()
            .cloned()
            .map(|item| match item {
                UserContent::ToolResult(mut result)
                    if tool_result_text(&result.content).len() > STALE_RESULT_FLOOR_BYTES =>
                {
                    result.content =
                        rig::OneOrMany::one(ToolResultContent::text(STALE_RESULT_PLACEHOLDER));
                    UserContent::ToolResult(result)
                }
                item => item,
            })
            .collect();
        if let Ok(rebuilt) = rig::OneOrMany::many(items) {
            *content = rebuilt;
        }
    }
}

/// One message's contribution to the byte budget: its serialized length, with each base64 image
/// counted at its flat token estimate instead of its (huge) literal length — mirroring how
/// [`estimate_tokens`] counts, so the budget and the gauge agree.
fn budget_len(message: &Message) -> usize {
    let serialized = serde_json::to_string(message)
        .map(|text| text.len())
        .unwrap_or(0);
    let mut adjusted = serialized;
    if let Message::User { content } = message {
        for item in content.iter() {
            if let UserContent::Image(Image {
                data: DocumentSourceKind::Base64(data),
                ..
            }) = item
            {
                adjusted = adjusted
                    .saturating_sub(data.len())
                    .saturating_add((IMAGE_TOKEN_ESTIMATE * ESTIMATE_BYTES_PER_TOKEN) as usize);
            }
        }
    }
    adjusted
}

fn budget_len_total(history: &[Message]) -> usize {
    history.iter().map(budget_len).sum()
}

/// Local token estimate for a history — the `estimated` source of the context gauge, used until
/// (and between) the provider's reported numbers. Byte-derived, images at their flat estimate.
pub fn estimate_tokens(history: &[Message]) -> u64 {
    (budget_len_total(history) as u64) / ESTIMATE_BYTES_PER_TOKEN
}

/// Local token estimate for a plain text (system prompt, context document, a draft message).
pub fn estimate_text_tokens(text: &str) -> u64 {
    (text.len() as u64) / ESTIMATE_BYTES_PER_TOKEN
}

/// A plain user message (text/image, no tool results) — the safe boundary for history trimming:
/// starting from it never splits an "assistant tool call / tool result" pair.
pub(crate) fn is_plain_user_text(message: &Message) -> bool {
    match message {
        Message::User { content } => content
            .iter()
            .all(|item| matches!(item, UserContent::Text(_) | UserContent::Image(_))),
        _ => false,
    }
}

/// Whether a tool result's text represents a failure: it parses as JSON carrying a top-level
/// `error` key. Never a substring scan — legitimate data can contain the word, and the check
/// runs on the full pre-truncation text.
pub(crate) fn tool_result_is_error(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .is_some_and(|value| value.get("error").is_some())
}

/// Whether a tool result's text is a denied approval: an error value carrying the top-level
/// denial marker (see [`crate::interact`]).
pub(crate) fn tool_result_is_denied(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .is_some_and(|value| {
            value.get("error").is_some()
                && value
                    .get(crate::interact::DENIED_KEY)
                    .and_then(Value::as_bool)
                    == Some(true)
        })
}

/// The concatenated text of a tool result.
pub(crate) fn tool_result_text(content: &rig::OneOrMany<ToolResultContent>) -> String {
    content
        .iter()
        .filter_map(|item| match item {
            ToolResultContent::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The concatenated text of a reasoning block.
pub(crate) fn reasoning_text(reasoning: &rig::message::Reasoning) -> String {
    reasoning
        .content
        .iter()
        .filter_map(|item| match item {
            ReasoningContent::Text { text, .. } | ReasoningContent::Summary(text) => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Truncate to at most `max` characters (not bytes — never split a UTF-8 code point), marking
/// the cut.
pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut truncated: String = text.chars().take(max).collect();
    truncated.push_str("… [truncated]");
    truncated
}

/// The display summary for a tool result's text: verbatim when it fits [`SUMMARY_BUDGET`],
/// otherwise clipped. A large JSON payload is clipped *structurally* — its oversized fields
/// collapse to markers while the shape and small values survive — so the summary stays valid
/// JSON and the UI keeps syntax-highlighting it. Non-JSON text has no structure to preserve and
/// falls back to a plain character cap.
pub(crate) fn clip_summary(text: &str) -> String {
    if text.len() <= SUMMARY_BUDGET {
        return text.to_owned();
    }
    match serde_json::from_str::<Value>(text) {
        Ok(value) => {
            // Re-serializing a clipped `Value` cannot fail; the char cap is a defensive floor.
            serde_json::to_string(&clip_json(value, SUMMARY_BUDGET))
                .unwrap_or_else(|_| truncate_chars(text, SUMMARY_BUDGET))
        }
        Err(_) => truncate_chars(text, SUMMARY_BUDGET),
    }
}

/// Serialized (compact) byte length of a JSON value.
fn json_len(value: &Value) -> usize {
    serde_json::to_string(value)
        .map(|text| text.len())
        .unwrap_or(0)
}

/// Structurally clip a JSON value toward `budget` serialized bytes, replacing the largest pieces
/// with markers so the result stays valid JSON with its shape intact:
/// - a string collapses to a head slice plus a `…[clipped N chars]` marker;
/// - an array keeps as many head elements as fit and appends a `…[+K of N items]` marker element;
/// - an object keeps every key, sharing the budget across their values, and drops only trailing
///   keys (with a marker key) when the keys alone overflow.
///
/// Scalars are already tiny. Adherence to `budget` is approximate — a few marker/overhead bytes
/// may spill — which is fine for a display cap; the guarantee that matters is "valid JSON, shape
/// kept".
fn clip_json(value: Value, budget: usize) -> Value {
    if json_len(&value) <= budget {
        return value;
    }
    match value {
        Value::String(text) => Value::String(clip_json_string(&text, budget)),
        Value::Array(items) => {
            let total = items.len();
            let mut kept: Vec<Value> = Vec::new();
            let mut used = 2; // the enclosing []
            for item in items {
                let remaining = budget.saturating_sub(used);
                let clipped = clip_json(item, remaining.max(64));
                let cost = json_len(&clipped) + 1; // + a comma
                // Always keep at least one element so an array never renders as pure marker.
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
            let mut used = 2; // the enclosing {}
            let mut dropped = 0;
            for (key, child) in map {
                let remaining = budget.saturating_sub(used);
                // Keep at least one key; once the keys alone crowd the budget, drop the rest.
                if remaining <= key.len() + 48 && !kept.is_empty() {
                    dropped += 1;
                    continue;
                }
                let clipped = clip_json(child, share.min(remaining).max(64));
                used += key.len() + json_len(&clipped) + 4; // "key":value,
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

/// Clip a single oversized string to a head slice that fits `budget`, marking the cut with the
/// original character count (never splitting a UTF-8 code point). The head is measured in
/// *bytes* — the unit `budget` itself is measured in — not chars: a char-counted cut would
/// overshoot a CJK payload's byte budget threefold.
fn clip_json_string(text: &str, budget: usize) -> String {
    let total = text.chars().count();
    // Leave room for the marker and the surrounding quotes in the serialized form.
    let keep = budget.saturating_sub(32);
    let mut end = keep.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[clipped {total} chars]", &text[..end])
}

/// Where a compaction cuts: the start of the newest exchange (the last plain user message).
/// Everything before the cut is summarized; the newest exchange survives verbatim. `0` means
/// the history is a single exchange — the caller summarizes all of it and keeps nothing.
pub fn compaction_cut(history: &[Message]) -> usize {
    history
        .iter()
        .rposition(is_plain_user_text)
        .unwrap_or_default()
}

/// Assemble a compacted history: the summary as a synthetic user message, an assistant
/// acknowledgement (keeping roles alternating for strict providers), then the kept tail. The
/// prefix and acknowledgement come from the deployment's [`Lexicon`] and are recognized back
/// out by [`crate::derive_ui_messages`] — deployment-stable by contract.
pub fn build_compacted_history(
    summary: &str,
    kept: Vec<Message>,
    lexicon: &Lexicon,
) -> Vec<Message> {
    let mut rebuilt = vec![
        Message::user(format!("{}{summary}", lexicon.compaction_summary_prefix)),
        Message::assistant(lexicon.compaction_ack.clone()),
    ];
    rebuilt.extend(kept);
    rebuilt
}

/// Caps keeping the compaction transcript proportionate: a tool result is evidence, not prose,
/// and the summarizer only needs enough of it to know what happened.
const TRANSCRIPT_ARGS_CHARS: usize = 400;
const TRANSCRIPT_RESULT_CHARS: usize = 1_500;

/// Render a history slice as the plaintext transcript the summarizer reads: role-labelled turns,
/// tool calls with clipped arguments and results, images as the lexicon's marker. Reasoning is
/// skipped — it never belongs to durable memory.
pub(crate) fn transcript(history: &[Message], lexicon: &Lexicon) -> String {
    // Tool call id → name, so results can be labelled usefully.
    let mut call_names: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for message in history {
        if let Message::Assistant { content, .. } = message {
            for item in content.iter() {
                if let AssistantContent::ToolCall(call) = item {
                    call_names.insert(&call.id, &call.function.name);
                }
            }
        }
    }

    let mut lines: Vec<String> = Vec::new();
    for message in history {
        match message {
            Message::User { content } => {
                for item in content.iter() {
                    match item {
                        UserContent::Text(text) => {
                            let trimmed = text.text.trim();
                            if !trimmed.is_empty() {
                                lines.push(format!("User:\n{trimmed}"));
                            }
                        }
                        UserContent::Image(_) => {
                            lines.push(format!("User: {}", lexicon.transcript_image_marker));
                        }
                        UserContent::ToolResult(result) => {
                            let name = call_names.get(result.id.as_str()).copied().unwrap_or("?");
                            let text = tool_result_text(&result.content);
                            lines.push(format!(
                                "Tool result ({name}): {}",
                                truncate_chars(&text, TRANSCRIPT_RESULT_CHARS)
                            ));
                        }
                        _ => {}
                    }
                }
            }
            Message::Assistant { content, .. } => {
                for item in content.iter() {
                    match item {
                        AssistantContent::Text(text) => {
                            let body = strip_think(&text.text);
                            let trimmed = body.trim();
                            if !trimmed.is_empty() {
                                lines.push(format!("Assistant:\n{trimmed}"));
                            }
                        }
                        AssistantContent::ToolCall(call) => {
                            lines.push(format!(
                                "Assistant → tool {}({})",
                                call.function.name,
                                truncate_chars(
                                    &call.function.arguments.to_string(),
                                    TRANSCRIPT_ARGS_CHARS
                                )
                            ));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    lines.join("\n\n")
}

/// The display form of one inline image: a data URL the UI renders directly (or the original
/// URL when the content was URL-sourced).
pub(crate) fn image_data_url(image: &Image) -> Option<String> {
    match &image.data {
        DocumentSourceKind::Base64(data) => {
            let mime = image
                .media_type
                .as_ref()
                .map(MimeType::to_mime_type)
                .unwrap_or("image/png");
            Some(format!("data:{mime};base64,{data}"))
        }
        DocumentSourceKind::Url(url) => Some(url.clone()),
        _ => None,
    }
}

/// The pruned-image placeholder, exposed for the display derivation (it is bookkeeping, not
/// something the user wrote).
pub(crate) fn is_pruned_image_placeholder(text: &str) -> bool {
    text == PRUNED_IMAGE_PLACEHOLDER
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig::OneOrMany;
    use rig::message::{ToolCall, ToolFunction, ToolResult};

    fn lexicon() -> Lexicon {
        Lexicon::default()
    }

    pub(crate) fn tool_loop_history() -> Vec<Message> {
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
    fn title_takes_the_first_line_capped() {
        assert_eq!(
            derive_title("为什么这条消息失败了？\n详细说明", &lexicon()),
            "为什么这条消息失败了？"
        );
        let long = "长".repeat(50);
        assert_eq!(derive_title(&long, &lexicon()).chars().count(), 30);
        assert_eq!(derive_title("   ", &lexicon()), "New conversation");
    }

    #[test]
    fn history_round_trips_through_json() {
        let history = tool_loop_history();
        let value = history_value(&history);
        let parsed = parse_history(&value);
        assert_eq!(history_value(&parsed), value);
    }

    #[test]
    fn malformed_stored_history_degrades_to_empty() {
        assert!(parse_history(&json!({"not": "an array"})).is_empty());
        assert!(parse_history(&json!([{"bogus": true}])).is_empty());
    }

    #[test]
    fn clip_summary_passes_small_payloads_through_verbatim() {
        let json = json!({ "notes": ["a", "b"], "count": 2 }).to_string();
        assert_eq!(clip_summary(&json), json);
        let text = "just a short plain-text result";
        assert_eq!(clip_summary(text), text);
    }

    #[test]
    fn clip_summary_clips_a_big_string_field_but_stays_valid_json() {
        let big = "x".repeat(SUMMARY_BUDGET * 3);
        let payload = json!({ "id": "msg-1", "status": "ok", "body": big }).to_string();
        let clipped = clip_summary(&payload);
        // Still valid JSON — the whole point of clipping structurally.
        let value: Value =
            serde_json::from_str(&clipped).expect("clipped summary must be valid JSON");
        // Structure preserved: the small keys survive untouched.
        assert_eq!(value["id"], json!("msg-1"));
        assert_eq!(value["status"], json!("ok"));
        // The oversized field collapsed to a marker, and the whole thing shrank under a ceiling.
        assert!(value["body"].as_str().unwrap().contains("[clipped"));
        assert!(clipped.len() < payload.len());
        assert!(clipped.len() <= SUMMARY_BUDGET * 2, "got {}", clipped.len());
    }

    #[test]
    fn clip_summary_clips_a_long_array_keeping_head_and_a_marker() {
        let rows: Vec<Value> = (0..5_000).map(|i| json!({ "i": i, "v": "row" })).collect();
        let payload = json!({ "rows": rows }).to_string();
        let clipped = clip_summary(&payload);
        let value: Value = serde_json::from_str(&clipped).expect("valid JSON");
        let arr = value["rows"].as_array().unwrap();
        // Head rows kept as real objects; the last element is the drop marker.
        assert!(arr.len() < 5_000);
        assert!(arr[0].is_object());
        assert!(
            arr.last()
                .unwrap()
                .as_str()
                .unwrap()
                .contains("of 5000 items")
        );
        assert!(clipped.len() <= SUMMARY_BUDGET * 2, "got {}", clipped.len());
    }

    #[test]
    fn clip_summary_budgets_multibyte_strings_by_bytes_not_chars() {
        // A CJK char is 3 UTF-8 bytes: a char-counted cut would blow the byte budget threefold.
        // The cut is byte-budgeted (at a char boundary), so the ceiling holds for any script.
        let big = "汉".repeat(SUMMARY_BUDGET);
        let payload = json!({ "id": "msg-1", "body": big }).to_string();
        let clipped = clip_summary(&payload);
        let value: Value = serde_json::from_str(&clipped).expect("valid JSON");
        assert_eq!(value["id"], json!("msg-1"));
        assert!(value["body"].as_str().unwrap().contains("[clipped"));
        assert!(clipped.len() <= SUMMARY_BUDGET, "got {}", clipped.len());
    }

    #[test]
    fn clip_summary_char_caps_oversized_non_json_text() {
        let text = "y".repeat(SUMMARY_BUDGET * 2);
        let clipped = clip_summary(&text);
        assert!(clipped.ends_with("… [truncated]"));
        // Plain text, not JSON — the char-cap path, not the structural one.
        assert!(serde_json::from_str::<Value>(&clipped).is_err());
        assert!(clipped.chars().count() <= SUMMARY_BUDGET + 20);
    }

    #[test]
    fn denial_marker_is_classified_by_key_not_substring() {
        assert!(tool_result_is_denied(
            "{\"error\":\"declined\",\"denied\":true}"
        ));
        assert!(!tool_result_is_denied("{\"error\":\"declined\"}"));
        assert!(!tool_result_is_denied("{\"denied\":true}"));
        assert!(!tool_result_is_denied("plain text mentioning denied"));
    }

    #[test]
    fn truncate_start_lands_on_a_plain_user_message() {
        let big = "x".repeat(HISTORY_BYTE_BUDGET / 2);
        let history = vec![
            Message::user(big.clone()),
            Message::assistant("one"),
            Message::user(big),
            Message::assistant("two"),
            Message::user("next question"),
            Message::assistant("answer"),
        ];
        let start = truncate_start(&history, HISTORY_BYTE_BUDGET);
        assert!(start > 0);
        assert!(budget_len_total(&history[start..]) <= HISTORY_BYTE_BUDGET);
        assert!(is_plain_user_text(&history[start]));
    }

    #[test]
    fn truncate_start_keeps_the_final_exchange_even_over_budget() {
        let huge = "x".repeat(HISTORY_BYTE_BUDGET * 2);
        let history = vec![Message::user(huge), Message::assistant("answer")];
        assert_eq!(truncate_start(&history, HISTORY_BYTE_BUDGET), 0);
    }

    #[test]
    fn assemble_context_prepends_the_memo_and_leaves_the_transcript_alone() {
        use rig::message::Reasoning;

        let transcript = vec![
            Message::user("最近的问题"),
            Message::Assistant {
                id: None,
                content: OneOrMany::many(vec![
                    AssistantContent::Reasoning(Reasoning::new("思考")),
                    AssistantContent::text("回答"),
                ])
                .expect("two items"),
            },
        ];
        let assembled = assemble_context(Some("此前的结论。"), &transcript, &lexicon());

        // Preamble: summary + acknowledgement, then the tail with reasoning stripped.
        assert_eq!(assembled.len(), 4);
        match &assembled[0] {
            Message::User { content } => match content.first() {
                UserContent::Text(text) => {
                    assert!(text.text.starts_with(&lexicon().compaction_summary_prefix));
                    assert!(text.text.contains("此前的结论。"));
                }
                _ => panic!("expected the summary text"),
            },
            _ => panic!("expected the summary user message"),
        }
        let Message::Assistant { content, .. } = &assembled[3] else {
            panic!("expected the tail assistant message");
        };
        assert_eq!(content.len(), 1, "assembly strips reasoning");

        // The transcript itself is untouched — the display still sees the reasoning.
        let Message::Assistant { content, .. } = &transcript[1] else {
            unreachable!()
        };
        assert_eq!(content.len(), 2);

        // No memo → the tail alone.
        assert_eq!(assemble_context(None, &transcript, &lexicon()).len(), 2);
    }

    pub(crate) fn base64_image_message(text: &str, data_len: usize) -> Message {
        use rig::message::ImageMediaType;
        Message::User {
            content: rig::OneOrMany::many(vec![
                UserContent::image_base64("x".repeat(data_len), Some(ImageMediaType::PNG), None),
                UserContent::text(text),
            ])
            .unwrap(),
        }
    }

    #[test]
    fn images_count_flat_for_budget_and_estimate() {
        let message = base64_image_message("看这张截图", 600_000);
        // The 600k base64 body must not count literally — flat estimate only.
        assert!(
            budget_len(&message) < 10_000,
            "got {}",
            budget_len(&message)
        );
        let history = vec![message, Message::assistant("好的")];
        let tokens = estimate_tokens(&history);
        assert!(
            (IMAGE_TOKEN_ESTIMATE..20_000).contains(&tokens),
            "got {tokens}"
        );
        // And the drop-loop cut must keep the (over-literal-budget) exchange: newest survives.
        assert_eq!(truncate_start(&history, HISTORY_BYTE_BUDGET), 0);
    }

    #[test]
    fn old_images_prune_to_placeholders_keeping_the_newest() {
        let mut history: Vec<Message> = (0..6)
            .flat_map(|index| {
                vec![
                    base64_image_message(&format!("图 {index}"), 64),
                    Message::assistant("看到了"),
                ]
            })
            .collect();
        prune_old_images(&mut history);
        let image_count = history
            .iter()
            .filter_map(|message| match message {
                Message::User { content } => Some(
                    content
                        .iter()
                        .filter(|item| matches!(item, UserContent::Image(_)))
                        .count(),
                ),
                _ => None,
            })
            .sum::<usize>();
        assert_eq!(image_count, MAX_HISTORY_IMAGES);
        // The newest message keeps its image; the oldest lost it to the placeholder.
        assert!(matches!(
            &history[10],
            Message::User { content } if content.iter().any(|item| matches!(item, UserContent::Image(_)))
        ));
        let Message::User { content } = &history[0] else {
            panic!("expected user message");
        };
        assert!(content.iter().any(
            |item| matches!(item, UserContent::Text(text) if text.text == PRUNED_IMAGE_PLACEHOLDER)
        ));
    }

    /// One user exchange: a question, a tool round whose result has `size` bytes, an answer.
    fn exchange_with_result(question: &str, call_id: &str, size: usize) -> Vec<Message> {
        vec![
            Message::user(question.to_owned()),
            Message::Assistant {
                id: None,
                content: OneOrMany::one(AssistantContent::ToolCall(ToolCall::new(
                    call_id.into(),
                    ToolFunction {
                        name: "get_note".into(),
                        arguments: json!({}),
                    },
                ))),
            },
            Message::User {
                content: OneOrMany::one(UserContent::ToolResult(ToolResult {
                    id: call_id.into(),
                    call_id: None,
                    content: OneOrMany::one(ToolResultContent::text("x".repeat(size))),
                })),
            },
            Message::assistant("答复"),
        ]
    }

    #[test]
    fn stale_oversized_tool_results_collapse_in_assembly_only() {
        let mut transcript = Vec::new();
        transcript.extend(exchange_with_result("第一问", "c1", 5_000)); // stale + big → elided
        transcript.extend(exchange_with_result("第二问", "c2", 100)); // stale + small → kept
        transcript.extend(exchange_with_result("第三问", "c3", 5_000)); // fresh (previous) → kept
        transcript.extend(exchange_with_result("第四问", "c4", 5_000)); // fresh (current) → kept

        let assembled = assemble_context(None, &transcript, &lexicon());
        let result_text = |history: &[Message], id: &str| -> String {
            history
                .iter()
                .find_map(|message| match message {
                    Message::User { content } => content.iter().find_map(|item| match item {
                        UserContent::ToolResult(result) if result.id == id => {
                            Some(tool_result_text(&result.content))
                        }
                        _ => None,
                    }),
                    _ => None,
                })
                .expect("result present")
        };

        assert!(result_text(&assembled, "c1").contains("elided"));
        assert_eq!(result_text(&assembled, "c2"), "x".repeat(100));
        assert_eq!(result_text(&assembled, "c3"), "x".repeat(5_000));
        assert_eq!(result_text(&assembled, "c4"), "x".repeat(5_000));
        // An elision is bookkeeping, not a failure — and never flags the tool card.
        assert!(!tool_result_is_error(&result_text(&assembled, "c1")));
        // Purity: the stored transcript keeps every byte; only the request view shrank.
        assert_eq!(result_text(&transcript, "c1"), "x".repeat(5_000));
        assert!(budget_len_total(&assembled) < budget_len_total(&transcript));
    }

    #[test]
    fn compaction_cut_finds_the_newest_exchange() {
        let history = tool_loop_history();
        assert_eq!(compaction_cut(&history), 0, "single exchange cuts at 0");
        let mut longer = tool_loop_history();
        longer.extend(tool_loop_history());
        assert_eq!(compaction_cut(&longer), 4);
    }

    #[test]
    fn transcript_labels_roles_tools_and_images() {
        let mut history = tool_loop_history();
        history.push(base64_image_message("这个报错", 64));
        let text = transcript(&history, &lexicon());
        assert!(text.contains("User:\n有哪些笔记？"));
        assert!(text.contains("Assistant → tool list_notes"));
        assert!(text.contains("Tool result (list_notes):"));
        assert!(text.contains("[image]"));
        assert!(!text.contains("base64"));
    }
}
