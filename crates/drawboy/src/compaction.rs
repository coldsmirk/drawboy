//! Context compaction: folding the older part of a conversation into a memo.
//!
//! The transcript is append-only and never shrinks; what shrinks is the model's view of it. A fold
//! moves the session's **watermark** forward: entries before it reach the model only as the
//! latest [`FoldRecord`]'s memo — an LLM summary — plus its **ledger**, a deterministic list of
//! every state-changing tool call before the watermark, so the model never forgets an action it
//! already took even when the summary blurs it (or the summarizer fails). Fold records are
//! themselves append-only and persisted, which is what lets the display show each compaction seam
//! where it happened and lets an auditor see exactly which memo the model was reading.
//!
//! When to fold ([`CompactionPolicy`]): once the context crosses `window − reserve`, keeping the
//! most recent `keep_recent_tokens` verbatim. Where to cut ([`plan_fold`]): only before a user or
//! assistant entry, never before a tool result (a result must stay with the call it answers).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::frame::CompactionMode;
use crate::transcript::{
    AssistantContent, Entry, InterruptReason, RoundEnd, ToolOutcome, UserContent,
};

/// The fold-record encoding written today (see [`crate::transcript::ENTRY_FORMAT`]).
pub const FOLD_FORMAT: u16 = 1;

/// Bytes per token of the local estimate: JSON-serialized English runs about four, UTF-8 CJK
/// lands nearby — close enough for decisions the provider's reported numbers correct each turn.
pub const ESTIMATE_BYTES_PER_TOKEN: u64 = 4;

/// Flat token estimate for one inline image: counting base64 as text would claim hundreds of
/// thousands of tokens for what providers bill around a thousand.
pub const IMAGE_TOKEN_ESTIMATE: u64 = 1_100;

/// How many ledger lines the model sees; older ones collapse to a count.
const LEDGER_VISIBLE: usize = 60;

/// Clipping for the summarizer's plaintext transcript and the ledger: a tool call is evidence,
/// not prose.
const TRANSCRIPT_ARGUMENTS_CHARS: usize = 400;
const TRANSCRIPT_RESULT_CHARS: usize = 1_500;
const LEDGER_ARGUMENTS_CHARS: usize = 240;

/// One fold: the append-only record of a compaction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoldRecord {
    /// The transcript's length when the fold ran — where the display shows the seam.
    pub at: u32,
    /// The watermark: entries before it reach the model only through `memo` and `ledger`.
    pub upto: u32,
    pub mode: CompactionMode,
    /// The summary standing in for everything before `upto`. A truncation fold carries the
    /// previous memo forward unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memo: Option<String>,
    /// Every state-changing call before `upto` that ran (or may have run), oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ledger: Vec<LedgerEntry>,
}

/// One state-changing tool call the conversation already made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub tool: String,
    /// The call's arguments, compact JSON, clipped.
    pub input: String,
    /// [`ToolOutcome::Succeeded`] or [`ToolOutcome::Unknown`] — the outcomes that may have
    /// changed the world.
    pub outcome: ToolOutcome,
}

/// One fold record as storage keeps it (opaque to adapters, like
/// [`crate::transcript::StoredEntry`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredFold {
    pub format: u16,
    pub body: String,
}

/// A stored fold record drawboy cannot read.
#[derive(Debug, thiserror::Error)]
pub enum FoldError {
    #[error("fold record format {0} is not supported by this build")]
    UnsupportedFormat(u16),
    #[error("fold record is malformed: {0}")]
    Malformed(#[from] serde_json::Error),
}

impl FoldRecord {
    pub fn encode(&self) -> StoredFold {
        StoredFold {
            format: FOLD_FORMAT,
            // Strings, numbers, and enums only: serialization cannot fail.
            body: serde_json::to_string(self).expect("fold records always serialize"),
        }
    }

    pub fn decode(stored: &StoredFold) -> Result<FoldRecord, FoldError> {
        match stored.format {
            1 => Ok(serde_json::from_str(&stored.body)?),
            other => Err(FoldError::UnsupportedFormat(other)),
        }
    }

    /// The model-facing text standing in for the folded past (English, like every model-facing
    /// string): the memo, then the ledger. `None` when the fold left nothing to say.
    pub fn context_text(&self) -> Option<String> {
        let mut sections = Vec::new();
        if let Some(memo) = self.memo.as_deref().filter(|memo| !memo.trim().is_empty()) {
            sections.push(format!(
                "The earlier part of this conversation was compacted into this summary, which \
                 stands in for it:\n<summary>\n{}\n</summary>",
                memo.trim()
            ));
        } else {
            sections.push(
                "The earlier part of this conversation was trimmed to fit the context window; \
                 no summary of it is available."
                    .to_owned(),
            );
        }
        if !self.ledger.is_empty() {
            let hidden = self.ledger.len().saturating_sub(LEDGER_VISIBLE);
            let mut lines = Vec::new();
            if hidden > 0 {
                lines.push(format!("- ({hidden} earlier actions omitted)"));
            }
            for entry in &self.ledger[hidden..] {
                let verdict = match entry.outcome {
                    ToolOutcome::Unknown => {
                        "outcome unknown — it may have taken effect; verify before retrying"
                    }
                    _ => "done",
                };
                lines.push(format!("- {}({}) — {verdict}", entry.tool, entry.input));
            }
            sections.push(format!(
                "State-changing actions already taken earlier in this conversation (their effects \
                 are real — do not repeat them unless the user asks):\n<executed_actions>\n{}\n\
                 </executed_actions>",
                lines.join("\n")
            ));
        }
        Some(sections.join("\n\n"))
    }
}

/// When and how much to fold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactionPolicy {
    /// Tokens kept free for the reply and the next request's growth: a fold triggers once the
    /// context crosses `window − reserve` (the reserve never exceeds a quarter of the window).
    pub reserve_tokens: u64,
    /// Recent context a fold keeps verbatim.
    pub keep_recent_tokens: u64,
    /// Ceiling on the assembled request body, independent of the window — it bounds the request
    /// even for models whose window a token threshold would never reach.
    pub max_request_bytes: usize,
}

impl Default for CompactionPolicy {
    fn default() -> Self {
        Self {
            reserve_tokens: 16_384,
            keep_recent_tokens: 20_000,
            max_request_bytes: 400_000,
        }
    }
}

impl CompactionPolicy {
    /// The occupancy past which the context must fold, for a model with `window` tokens.
    pub fn threshold(&self, window: u64) -> u64 {
        window.saturating_sub(self.reserve_tokens.min(window / 4))
    }
}

/// Where a fold cuts the model-visible tail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FoldPlan {
    /// Entries `[..cut]` of the tail fold into the memo.
    pub cut: usize,
    /// The kept tail starts mid-turn (with an assistant round): the fold swallowed the latest
    /// user request, so the memo must state it precisely.
    pub splits_turn: bool,
}

/// Choose where to fold `tail` (the entries after the watermark), keeping at least
/// `keep_recent_tokens` verbatim. The cut lands on the first valid boundary — a user or assistant
/// entry, never a tool result — at or after the point where the recent budget is reached; if no
/// boundary lies there, on the last one before it. `None` when there is nothing to fold.
pub(crate) fn plan_fold(tail: &[Entry], keep_recent_tokens: u64) -> Option<FoldPlan> {
    let is_boundary = |index: usize| {
        matches!(
            tail.get(index),
            Some(Entry::User(_)) | Some(Entry::Assistant(_))
        )
    };
    let mut kept = 0u64;
    let mut budget_reached_at = None;
    for (index, entry) in tail.iter().enumerate().rev() {
        kept += estimate_entry_tokens(entry);
        if kept >= keep_recent_tokens {
            budget_reached_at = Some(index);
            break;
        }
    }
    // The whole tail fits the recent budget: nothing needs to fold.
    let reached = budget_reached_at?;
    let cut = (reached..tail.len())
        .find(|&index| is_boundary(index))
        .or_else(|| (1..reached).rev().find(|&index| is_boundary(index)))?;
    if cut == 0 {
        return None;
    }
    Some(FoldPlan {
        cut,
        splits_turn: matches!(tail[cut], Entry::Assistant(_)),
    })
}

/// The ledger after folding `folded`: `previous` plus every state-changing call in `folded` that
/// ran or may have run.
pub(crate) fn extend_ledger(previous: &[LedgerEntry], folded: &[Entry]) -> Vec<LedgerEntry> {
    let mut inputs = std::collections::HashMap::new();
    let mut ledger = previous.to_vec();
    for entry in folded {
        match entry {
            Entry::Assistant(round) => {
                for call in round.tool_calls() {
                    inputs.insert(call.call_id.as_str(), &call.input);
                }
            }
            Entry::ToolResult(result)
                if result.mutating
                    && matches!(
                        result.outcome,
                        ToolOutcome::Succeeded | ToolOutcome::Unknown
                    ) =>
            {
                let input = inputs
                    .get(result.call_id.as_str())
                    .map(|input| clip_chars(&compact_json(input), LEDGER_ARGUMENTS_CHARS))
                    .unwrap_or_default();
                ledger.push(LedgerEntry {
                    tool: result.name.clone(),
                    input,
                    outcome: result.outcome,
                });
            }
            _ => {}
        }
    }
    ledger
}

/// The local token estimate of one entry as the model would read it: text by bytes, images at
/// their flat estimate, reasoning not at all (earlier turns' reasoning never reaches the model).
pub(crate) fn estimate_entry_tokens(entry: &Entry) -> u64 {
    let bytes = |text: &str| text.len() as u64 / ESTIMATE_BYTES_PER_TOKEN;
    match entry {
        Entry::User(user) => user
            .content
            .iter()
            .map(|content| match content {
                UserContent::Text { text } => bytes(text),
                UserContent::Image { .. } => IMAGE_TOKEN_ESTIMATE,
            })
            .sum(),
        Entry::Assistant(round) => round
            .content
            .iter()
            .map(|content| match content {
                AssistantContent::Text { text } => bytes(text),
                AssistantContent::ToolCall(call) => {
                    bytes(&call.name) + bytes(&compact_json(&call.input))
                }
                AssistantContent::Reasoning(_) => 0,
            })
            .sum(),
        Entry::ToolResult(result) => bytes(&compact_json(&result.output)),
    }
}

/// The summarizer's instructions for one fold (the user message of its request).
pub(crate) fn summary_request(
    previous_memo: Option<&str>,
    folded: &[Entry],
    splits_turn: bool,
) -> String {
    let mut request = String::new();
    if let Some(memo) = previous_memo.filter(|memo| !memo.trim().is_empty()) {
        request.push_str(&format!(
            "<previous_summary>\n{}\n</previous_summary>\n\n",
            memo.trim()
        ));
    }
    request.push_str(&format!(
        "<conversation>\n{}\n</conversation>\n\n",
        render_transcript(folded)
    ));
    request.push_str(if previous_memo.is_some() {
        "The conversation above continues the one summarized in <previous_summary>. Write the \
         updated memo: keep everything the previous summary records that still holds, add the new \
         progress, decisions, and resources, move finished work from in-progress to done, and \
         update the open issues."
    } else {
        "Write the memo for the conversation above."
    });
    if splits_turn {
        request.push_str(
            " The conversation continues past this point and its latest request is still in \
             progress: state that request precisely, with what has been done for it so far.",
        );
    }
    request
}

/// The folded slice as the plaintext transcript the summarizer reads: role-labelled, tool calls
/// and results clipped, images and reasoning left out.
pub(crate) fn render_transcript(entries: &[Entry]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for entry in entries {
        match entry {
            Entry::User(user) => {
                for content in &user.content {
                    match content {
                        UserContent::Text { text } if !text.trim().is_empty() => {
                            lines.push(format!("User:\n{}", text.trim()));
                        }
                        UserContent::Image { .. } => lines.push("User: [image]".to_owned()),
                        UserContent::Text { .. } => {}
                    }
                }
            }
            Entry::Assistant(round) => {
                for content in &round.content {
                    match content {
                        AssistantContent::Text { text } if !text.trim().is_empty() => {
                            lines.push(format!("Assistant:\n{}", text.trim()));
                        }
                        AssistantContent::ToolCall(call) => lines.push(format!(
                            "Assistant → tool {}({})",
                            call.name,
                            clip_chars(&compact_json(&call.input), TRANSCRIPT_ARGUMENTS_CHARS)
                        )),
                        AssistantContent::Text { .. } | AssistantContent::Reasoning(_) => {}
                    }
                }
                if let RoundEnd::Interrupted { reason } = &round.end {
                    lines.push(format!(
                        "(the reply was interrupted: {})",
                        describe(*reason)
                    ));
                }
            }
            Entry::ToolResult(result) => lines.push(format!(
                "Tool result ({}, {}): {}",
                result.name,
                outcome_label(result.outcome),
                clip_chars(&compact_json(&result.output), TRANSCRIPT_RESULT_CHARS)
            )),
        }
    }
    lines.join("\n\n")
}

fn describe(reason: InterruptReason) -> &'static str {
    match reason {
        InterruptReason::ClientGone => "the user's connection dropped",
        InterruptReason::Cancelled => "the user stopped it",
        InterruptReason::Superseded => "a newer turn took over",
        InterruptReason::ToolTimeout => "a tool ran out of time",
        InterruptReason::AuditUnavailable => "the record could not be saved",
        InterruptReason::MaxRounds => "the tool-round limit was reached",
        InterruptReason::Shutdown => "the server shut down",
        InterruptReason::Internal => "an internal error",
        InterruptReason::ProviderError { .. } => "the model call failed",
    }
}

fn outcome_label(outcome: ToolOutcome) -> &'static str {
    match outcome {
        ToolOutcome::Succeeded => "succeeded",
        ToolOutcome::Failed => "failed",
        ToolOutcome::Denied => "denied by the user",
        ToolOutcome::Unknown => "outcome unknown",
        ToolOutcome::NotExecuted => "not executed",
    }
}

pub(crate) fn compact_json(value: &Value) -> String {
    // `Value` serialization cannot fail.
    serde_json::to_string(value).expect("json values always serialize")
}

/// Truncate to at most `max` characters (never splitting a code point), marking the cut.
pub(crate) fn clip_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_owned(),
        Some((end, _)) => format!("{}… [truncated]", &text[..end]),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::transcript::{AssistantEntry, Origin, ToolCallBlock, ToolResultEntry, UserEntry};

    fn user(text: &str) -> Entry {
        Entry::User(UserEntry {
            message_id: "m".into(),
            content: vec![UserContent::Text { text: text.into() }],
        })
    }

    fn reply(text: &str) -> Entry {
        Entry::Assistant(AssistantEntry {
            origin: Origin {
                provider: "deepseek".into(),
                model: "deepseek-v4-pro".into(),
            },
            content: vec![AssistantContent::Text { text: text.into() }],
            end: RoundEnd::Stop,
            usage: None,
        })
    }

    fn call(id: &str, name: &str, input: Value) -> Entry {
        Entry::Assistant(AssistantEntry {
            origin: Origin {
                provider: "deepseek".into(),
                model: "deepseek-v4-pro".into(),
            },
            content: vec![AssistantContent::ToolCall(ToolCallBlock {
                call_id: id.into(),
                name: name.into(),
                input,
                provider_ids: None,
            })],
            end: RoundEnd::ToolUse,
            usage: None,
        })
    }

    fn result(id: &str, name: &str, mutating: bool, outcome: ToolOutcome) -> Entry {
        Entry::ToolResult(ToolResultEntry {
            call_id: id.into(),
            name: name.into(),
            mutating,
            outcome,
            output: json!({"ok": true}),
            data: vec![],
        })
    }

    #[test]
    fn folds_cut_only_before_user_or_assistant_entries() {
        let big = "x".repeat(4_000); // ~1000 tokens each
        let tail = vec![
            user(&big),
            call("c1", "list_notes", json!({})),
            result("c1", "list_notes", false, ToolOutcome::Succeeded),
            reply(&big),
            user(&big),
            reply(&big),
        ];
        // Keep ~1500 tokens: the budget is reached inside the last exchange's user message, whose
        // entry is itself a boundary.
        let plan = plan_fold(&tail, 1_500).unwrap();
        assert_eq!(plan.cut, 4);
        assert!(!plan.splits_turn);
        // Keep ~800 tokens: reached at the final reply — an assistant boundary, so the fold
        // splits the latest turn.
        let plan = plan_fold(&tail, 800).unwrap();
        assert_eq!(plan.cut, 5);
        assert!(plan.splits_turn);
    }

    #[test]
    fn a_tool_result_is_never_a_cut_point() {
        let big = "x".repeat(8_000);
        let tail = vec![
            user("go"),
            call("c1", "fetch", json!({})),
            Entry::ToolResult(ToolResultEntry {
                call_id: "c1".into(),
                name: "fetch".into(),
                mutating: false,
                outcome: ToolOutcome::Succeeded,
                output: json!(big),
                data: vec![],
            }),
        ];
        // The budget is reached at the result; the first boundary after it does not exist, so
        // the cut falls back to the call that issued it.
        let plan = plan_fold(&tail, 100).unwrap();
        assert_eq!(plan.cut, 1);
        assert!(plan.splits_turn);
    }

    #[test]
    fn nothing_folds_when_the_tail_fits() {
        assert_eq!(plan_fold(&[user("hi"), reply("hello")], 20_000), None);
        assert_eq!(plan_fold(&[], 0), None);
    }

    #[test]
    fn the_ledger_keeps_state_changing_calls_that_may_have_run() {
        let folded = vec![
            user("save things"),
            call("c1", "save_note", json!({"title": "milk"})),
            result("c1", "save_note", true, ToolOutcome::Succeeded),
            call("c2", "save_note", json!({"title": "eggs"})),
            result("c2", "save_note", true, ToolOutcome::Denied),
            call("c3", "sync_remote", json!({})),
            result("c3", "sync_remote", true, ToolOutcome::Unknown),
            call("c4", "list_notes", json!({})),
            result("c4", "list_notes", false, ToolOutcome::Succeeded),
        ];
        let previous = vec![LedgerEntry {
            tool: "delete_note".into(),
            input: "{\"id\":1}".into(),
            outcome: ToolOutcome::Succeeded,
        }];
        let ledger = extend_ledger(&previous, &folded);
        assert_eq!(ledger.len(), 3);
        assert_eq!(ledger[1].tool, "save_note");
        assert_eq!(ledger[1].input, "{\"title\":\"milk\"}");
        assert_eq!(ledger[2].outcome, ToolOutcome::Unknown);

        let record = FoldRecord {
            at: 9,
            upto: 9,
            mode: CompactionMode::Truncate,
            memo: None,
            ledger,
        };
        let text = record.context_text().unwrap();
        assert!(text.contains("no summary"));
        assert!(text.contains("save_note({\"title\":\"milk\"}) — done"));
        assert!(text.contains("sync_remote({}) — outcome unknown"));
    }

    #[test]
    fn fold_records_round_trip_through_storage() {
        let record = FoldRecord {
            at: 12,
            upto: 8,
            mode: CompactionMode::Summary,
            memo: Some("earlier".into()),
            ledger: vec![],
        };
        assert_eq!(FoldRecord::decode(&record.encode()).unwrap(), record);
        assert!(matches!(
            FoldRecord::decode(&StoredFold {
                format: 7,
                body: "{}".into()
            }),
            Err(FoldError::UnsupportedFormat(7))
        ));
    }

    #[test]
    fn the_summary_request_frames_updates_and_split_turns() {
        let folded = vec![user("plan the migration"), reply("here is the plan")];
        let fresh = summary_request(None, &folded, false);
        assert!(fresh.contains("<conversation>\nUser:\nplan the migration"));
        assert!(fresh.ends_with("Write the memo for the conversation above."));
        let update = summary_request(Some("old memo"), &folded, true);
        assert!(update.starts_with("<previous_summary>\nold memo"));
        assert!(update.contains("updated memo"));
        assert!(update.contains("still in progress"));
    }

    #[test]
    fn the_threshold_reserves_at_most_a_quarter_of_the_window() {
        let policy = CompactionPolicy::default();
        assert_eq!(policy.threshold(200_000), 200_000 - 16_384);
        assert_eq!(policy.threshold(8_192), 8_192 - 2_048);
    }

    #[test]
    fn clipping_never_splits_a_code_point() {
        assert_eq!(clip_chars("你好世界", 2), "你好… [truncated]");
        assert_eq!(clip_chars("short", 10), "short");
    }
}
