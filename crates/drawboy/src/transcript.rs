//! The conversation record: drawboy's own, versioned transcript model.
//!
//! A session's transcript is an append-only sequence of [`Entry`] values, persisted one row per
//! entry as a [`StoredEntry`] (an encoding format number plus the entry's JSON). It is drawboy's
//! schema — never a provider SDK's — so an upgrade of rig or of a provider changes only the replay
//! mapping ([`crate::replay`]), never the stored record. What a provider issued for a round (a
//! reasoning item's signature or encrypted payload, a call's id) is kept as that provider's own
//! item, verbatim and opaque, beside drawboy's canonical fields: the canonical fields are what
//! every view and every other model reads; the item is what a same-model replay hands back. Two
//! views derive from it: the per-request model context ([`crate::replay`]) and the display
//! messages ([`crate::derive_ui_messages`]).
//!
//! Shape: a user turn is one [`UserEntry`] followed by its rounds; a round is one
//! [`AssistantEntry`] (one provider request's output, in stream order) followed by one
//! [`ToolResultEntry`] per tool call it made, in call order. Every call gets exactly one result
//! whatever happens to the turn — a call that never ran carries [`ToolOutcome::NotExecuted`], one
//! cut off mid-execution [`ToolOutcome::Unknown`] — so every transcript prefix that ends on a
//! round boundary is a valid provider request.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::failure::FailureClass;
use crate::interact::{Interaction, Verdict};
use crate::usage::TokenUsage;

/// The entry encoding written today. Bump it — keeping a decoder for every earlier value — when an
/// entry's JSON shape changes incompatibly; stored rows carry the number they were written with.
///
/// Format 2 keeps a provider's items verbatim ([`ReasoningBlock::native`], [`ProviderCall`]) where
/// format 1 kept typed fragments of them (reasoning pieces, call and item ids); a format-1 entry
/// decodes with its canonical fields and no provider items, so its rounds replay canonically.
pub const ENTRY_FORMAT: u16 = 2;

/// One persisted transcript entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Entry {
    User(UserEntry),
    Assistant(AssistantEntry),
    ToolResult(ToolResultEntry),
}

/// The user's message that opened a turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserEntry {
    /// The send identity (PROTOCOL.md §7.2): client-minted, echoed for reconciliation.
    pub message_id: String,
    pub content: Vec<UserContent>,
}

/// One part of a user message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum UserContent {
    Text {
        text: String,
    },
    /// An inline image, base64-encoded (no `data:` prefix).
    Image {
        media_type: ImageType,
        data: String,
    },
}

/// The image formats every supported vision provider accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageType {
    Png,
    Jpeg,
    Webp,
    Gif,
}

impl ImageType {
    pub const ALL: [ImageType; 4] = [
        ImageType::Png,
        ImageType::Jpeg,
        ImageType::Webp,
        ImageType::Gif,
    ];

    /// Parse a MIME type (`image/png`, …), case-insensitively.
    pub fn from_mime(mime: &str) -> Option<Self> {
        let mime = mime.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|kind| kind.mime() == mime)
    }

    pub fn mime(self) -> &'static str {
        match self {
            ImageType::Png => "image/png",
            ImageType::Jpeg => "image/jpeg",
            ImageType::Webp => "image/webp",
            ImageType::Gif => "image/gif",
        }
    }

    /// The format the bytes actually are, judged by their magic number — the check that a
    /// declared media type is not a lie before the bytes are persisted and replayed to a provider.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            Some(ImageType::Png)
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(ImageType::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(ImageType::Gif)
        } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
            Some(ImageType::Webp)
        } else {
            None
        }
    }
}

/// The most bytes one [`ToolImage`] holds: every request that carries it carries it whole, and a
/// provider refuses a request with an image larger than it takes.
pub const MAX_TOOL_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// An image a tool gives beside its value ([`crate::ToolOutput::with_image`]): what the model sees
/// where it reads images, and what the call's view shows.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolImage {
    media_type: ImageType,
    /// The bytes, base64-encoded (no `data:` prefix).
    data: String,
}

impl ToolImage {
    /// The image `bytes` are, its format read off them.
    pub fn new(bytes: impl AsRef<[u8]>) -> Result<Self, ToolImageError> {
        let bytes = bytes.as_ref();
        if bytes.len() > MAX_TOOL_IMAGE_BYTES {
            return Err(ToolImageError::TooLarge { bytes: bytes.len() });
        }
        let media_type = ImageType::sniff(bytes).ok_or(ToolImageError::UnknownFormat)?;
        Ok(Self {
            media_type,
            data: BASE64.encode(bytes),
        })
    }

    pub fn media_type(&self) -> ImageType {
        self.media_type
    }

    /// The bytes, base64-encoded (no `data:` prefix).
    pub fn data(&self) -> &str {
        &self.data
    }
}

/// Its format and its length: the bytes themselves are no use in a log.
impl fmt::Debug for ToolImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolImage")
            .field("media_type", &self.media_type)
            .field("data", &format_args!("{} base64 bytes", self.data.len()))
            .finish()
    }
}

/// Bytes that make no [`ToolImage`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ToolImageError {
    #[error("the image is not a PNG, JPEG, WebP, or GIF")]
    UnknownFormat,
    #[error("the image is {bytes} bytes, more than the {MAX_TOOL_IMAGE_BYTES} one may be")]
    TooLarge { bytes: usize },
}

/// One provider round: the output of one request, in stream order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssistantEntry {
    /// The provider and model that produced the round. Replay sends provider-issued identifiers
    /// and reasoning signatures back only to this origin.
    pub origin: Origin,
    pub content: Vec<AssistantContent>,
    /// How the round ended.
    pub end: RoundEnd,
    /// The round's normalized token accounting, when the provider reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
}

impl AssistantEntry {
    /// The tool calls the round made, in call order.
    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCallBlock> {
        self.content.iter().filter_map(|content| match content {
            AssistantContent::ToolCall(call) => Some(call),
            _ => None,
        })
    }

    /// Whether the round showed anything: text, readable reasoning, or a tool call. Exactly the
    /// rounds that opened a step on the live stream — a round of hidden reasoning alone opened
    /// none, and derives none.
    pub fn is_visible(&self) -> bool {
        self.content.iter().any(AssistantContent::is_visible)
    }

    /// Whether the round was cut short.
    pub fn interruption(&self) -> Option<&InterruptReason> {
        match &self.end {
            RoundEnd::Interrupted { reason } => Some(reason),
            _ => None,
        }
    }
}

/// Which provider (by its id) and model produced a round — and, where the transport
/// reported it, the wire the round came over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub provider: String,
    pub model: String,
    /// The wire identity a same-model replay is checked against before the round's provider items
    /// go back (absent on rounds recorded before it was kept, which replay canonically).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire: Option<WireOrigin>,
}

/// The provider wire a round was produced on, as the transport reported it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireOrigin {
    /// The wire format (`anthropic.messages`, `openai.responses`, `openai.chat`).
    pub api: String,
    /// The provider name the wire reports (`deepseek`, `openai`).
    pub provider: String,
    /// The fingerprint of the tools and system prompt the round was made under, for wires whose
    /// provider items are bound to them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

/// One piece of a round's output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AssistantContent {
    Reasoning(ReasoningBlock),
    Text {
        text: String,
        /// The provider's own item for this text, verbatim (an output item's id, its citations).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        native: Option<Value>,
    },
    ToolCall(ToolCallBlock),
}

impl AssistantContent {
    /// Answer text with no provider item.
    pub fn text(text: impl Into<String>) -> Self {
        AssistantContent::Text {
            text: text.into(),
            native: None,
        }
    }

    /// Whether the piece has a display form (redacted reasoning has none).
    pub fn is_visible(&self) -> bool {
        match self {
            AssistantContent::Reasoning(block) => !block.text.is_empty(),
            AssistantContent::Text { text, .. } => !text.is_empty(),
            AssistantContent::ToolCall(_) => true,
        }
    }
}

/// One reasoning item: the readable text as it streamed, and the provider's own item — its
/// signature, its encrypted payload, its id — which a same-model replay must hand back intact.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReasoningBlock {
    /// The human-readable reasoning, summaries included, exactly as the live view showed it.
    pub text: String,
    /// Whether the provider withheld the reasoning (its item carries it, unreadable).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub redacted: bool,
    /// The provider's reasoning item, verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Value>,
}

/// One tool call the model made.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCallBlock {
    /// drawboy's call id — unique within the session and valid on every provider's wire
    /// ([`mint_call_id`]). The protocol's `tool_call_id` and the result's correlation key.
    pub call_id: String,
    pub name: String,
    pub input: Value,
    /// What the provider issued for the call, replayed only to the call's origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderCall>,
}

/// What a provider issued for one tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderCall {
    /// The call id the provider correlates results by (`toolu_…`, `call_…`), when it sent one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The provider's call item, verbatim (OpenAI Responses keeps its `fc_…` item id there).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Value>,
}

/// How a round ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RoundEnd {
    /// The model finished its reply.
    Stop,
    /// The model requested tools; their results follow.
    ToolUse,
    /// The output reached its token limit.
    Length,
    /// The provider's content filter stopped the output.
    ContentFilter,
    /// The round — and with it the turn — was cut short.
    Interrupted { reason: InterruptReason },
}

/// Why a turn was cut short. Persisted on the interrupted round, so the restored view names the
/// same cause the live stream did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case")]
#[non_exhaustive]
pub enum InterruptReason {
    /// The client's stream went away mid-turn.
    ClientGone,
    /// The user cancelled the turn.
    Cancelled,
    /// Another turn claimed the session after missed lease renewals.
    Superseded,
    /// A tool overran its runtime budget.
    ToolTimeout,
    /// A durable checkpoint could not be written; the turn stopped before its next side effect.
    AuditUnavailable,
    /// The turn reached its tool-round limit.
    MaxRounds,
    /// The server began shutting down.
    Shutdown,
    /// The turn failed unexpectedly inside drawboy or a host tool.
    Internal,
    /// The provider request failed.
    ProviderError { class: FailureClass },
}

impl InterruptReason {
    /// The machine-readable code the wire and the UI use (PROTOCOL.md §3.2).
    pub fn code(self) -> &'static str {
        match self {
            InterruptReason::ClientGone => "client_gone",
            InterruptReason::Cancelled => "cancelled",
            InterruptReason::Superseded => "superseded",
            InterruptReason::ToolTimeout => "tool_timeout",
            InterruptReason::AuditUnavailable => "audit_unavailable",
            InterruptReason::MaxRounds => "max_rounds",
            InterruptReason::Shutdown => "shutdown",
            InterruptReason::Internal => "internal",
            InterruptReason::ProviderError { .. } => "provider_error",
        }
    }
}

/// The recorded result of one tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolResultEntry {
    pub call_id: String,
    pub name: String,
    /// Whether the tool declared a state-changing effect when the call was made — recorded so the
    /// transcript alone says which calls changed the world (the compaction ledger reads it), even
    /// after the tool is renamed or retired.
    #[serde(default)]
    pub mutating: bool,
    /// The cards the call showed the user, in the order it showed them, each with the answer it
    /// got: the restored view tells the calls the user answered from those they never met, as the
    /// live one does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interactions: Vec<Interaction>,
    pub outcome: ToolOutcome,
    /// What the model reads back: the tool's own value, or an `error` — the tool's, or drawboy's
    /// for a call that did not run.
    pub output: Value,
    /// What a view is given in the place of the output or the error, where the tool gave one. A
    /// `null` is given too: it shows the reader nothing.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::json::present"
    )]
    pub display: Option<Value>,
    /// The images the tool gave beside its output: the model's and the view's alike.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ToolImage>,
    /// Host data parts the tool emitted while it ran, in emission order — display only, never
    /// sent to the model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data: Vec<DataPart>,
}

impl ToolResultEntry {
    /// A call's result with nothing asked, shown, or emitted beside it.
    pub fn new(call: &ToolCallBlock, mutating: bool, outcome: ToolOutcome, output: Value) -> Self {
        Self {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            mutating,
            interactions: Vec::new(),
            outcome,
            output,
            display: None,
            images: Vec::new(),
            data: Vec::new(),
        }
    }

    /// The input `call`, whose result this is, ran with, as far as it is recorded: what its card
    /// asked approval of, where it had one, which its tool may have made ready first. Of a call that
    /// ran without a card it is what the model wrote: what its tool made of that is not recorded.
    pub fn input_run<'a>(&'a self, call: &'a ToolCallBlock) -> &'a Value {
        self.interactions
            .iter()
            .rev()
            .find_map(|card| match card {
                Interaction::Approval { input, .. } => Some(input),
                _ => None,
            })
            .unwrap_or(&call.input)
    }

    /// What the user said in declining the call, where they said anything.
    pub fn denial_reason(&self) -> Option<&str> {
        self.interactions.iter().rev().find_map(|card| match card {
            Interaction::Approval {
                answer: Some(Verdict::Denied { reason }),
                ..
            } => reason.as_deref(),
            _ => None,
        })
    }
}

/// How a tool call turned out. A closed set: whoever reads one must say what each means, and a sixth
/// is a change every reader has to answer for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome {
    /// The tool ran and gave its output.
    Succeeded,
    /// The tool ran and failed — or its input was refused before it could.
    Failed,
    /// The user denied the approval card; the tool never ran.
    Denied,
    /// The call may have taken effect: its end was never observed — the intent checkpoint's verdict,
    /// and that of a call cut off mid-execution — or its tool says so ([`crate::ToolError::unknown`]).
    Unknown,
    /// The tool never ran — the turn ended first.
    NotExecuted,
}

/// One host extension part (PROTOCOL.md §3.6 `data`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DataPart {
    pub data_type: String,
    pub payload: Value,
}

/// One entry as storage keeps it: the encoding format it was written with and its JSON text.
/// Opaque to storage adapters — only [`Entry::decode`] interprets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredEntry {
    pub format: u16,
    pub body: String,
}

/// A stored entry drawboy cannot read.
#[derive(Debug, thiserror::Error)]
pub enum TranscriptError {
    #[error("transcript entry format {0} is not supported by this build")]
    UnsupportedFormat(u16),
    #[error("transcript entry {position} is malformed: {source}")]
    Malformed {
        position: usize,
        source: serde_json::Error,
    },
}

impl Entry {
    /// Encode for storage in the current [`ENTRY_FORMAT`].
    pub fn encode(&self) -> StoredEntry {
        StoredEntry {
            format: ENTRY_FORMAT,
            // Every field is a string, number, bool, or `serde_json::Value`: serialization of
            // these types cannot fail.
            body: serde_json::to_string(self).expect("transcript entries always serialize"),
        }
    }

    /// Decode one stored entry; `position` names it in the error.
    pub fn decode(stored: &StoredEntry, position: usize) -> Result<Entry, TranscriptError> {
        let malformed = |source| TranscriptError::Malformed { position, source };
        match stored.format {
            1 => {
                let mut body: Value = serde_json::from_str(&stored.body).map_err(malformed)?;
                upgrade_format_1(&mut body);
                serde_json::from_value(body).map_err(malformed)
            }
            2 => serde_json::from_str(&stored.body).map_err(malformed),
            other => Err(TranscriptError::UnsupportedFormat(other)),
        }
    }
}

/// Rewrite a format-1 entry into format 2's shape: a reasoning item's typed pieces become its
/// readable text (and the redacted flag when only opaque pieces were left), a call's provider ids
/// its provider call id. The provider items themselves were never kept, so the round replays
/// canonically from here on.
fn upgrade_format_1(entry: &mut Value) {
    if entry.get("kind").and_then(Value::as_str) != Some("assistant") {
        return;
    }
    if let Some(content) = entry.get_mut("content").and_then(Value::as_array_mut) {
        for part in content.iter_mut() {
            match part.get("type").and_then(Value::as_str) {
                Some("reasoning") => {
                    let pieces = part
                        .get("pieces")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let text: String = pieces
                        .iter()
                        .filter(|piece| {
                            matches!(
                                piece.get("type").and_then(Value::as_str),
                                Some("text" | "summary")
                            )
                        })
                        .filter_map(|piece| piece.get("text").and_then(Value::as_str))
                        .collect();
                    let redacted = text.is_empty()
                        && pieces.iter().any(|piece| {
                            piece.get("type").and_then(Value::as_str) == Some("redacted")
                        });
                    let mut upgraded = serde_json::Map::new();
                    upgraded.insert("type".into(), "reasoning".into());
                    upgraded.insert("text".into(), text.into());
                    if redacted {
                        upgraded.insert("redacted".into(), true.into());
                    }
                    *part = Value::Object(upgraded);
                }
                Some("tool_call") => {
                    if let Some(object) = part.as_object_mut()
                        && let Some(ids) = object.remove("provider_ids")
                        && let Some(id) = ids.get("call_id").and_then(Value::as_str)
                    {
                        object.insert("provider".into(), serde_json::json!({ "id": id }));
                    }
                }
                _ => {}
            }
        }
    }
}

/// Encode a run of entries for storage.
pub fn encode_entries(entries: &[Entry]) -> Vec<StoredEntry> {
    entries.iter().map(Entry::encode).collect()
}

/// Decode a stored run of entries, all or nothing: a transcript that cannot be read whole must
/// never be treated as a shorter one (a later write would then erase what could not be read).
/// `first_position` is the run's offset in the session, for error messages.
pub fn decode_entries(
    stored: &[StoredEntry],
    first_position: usize,
) -> Result<Vec<Entry>, TranscriptError> {
    stored
        .iter()
        .enumerate()
        .map(|(index, entry)| Entry::decode(entry, first_position + index))
        .collect()
}

/// The longest session title, in characters.
const TITLE_CHARS: usize = 30;

/// A session title from a first user message: its first line that says something where it is short
/// enough for a list — a longer one cut short with an ellipsis, so a list never shows a clipped line
/// as whole. `None` where the message says nothing (blank, or an image alone).
pub fn derive_title(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    if line.chars().count() <= TITLE_CHARS {
        return Some(line.to_owned());
    }
    let kept: String = line.chars().take(TITLE_CHARS - 1).collect();
    Some(format!("{}…", kept.trim_end()))
}

/// Mint a tool call id: `call_` plus 32 hex digits — 37 characters of `[A-Za-z0-9_]`, inside every
/// supported provider's id rules (Anthropic `^[a-zA-Z0-9_-]{1,64}$`, OpenAI Chat's 40-character
/// ceiling).
pub fn mint_call_id() -> String {
    format!("call_{}", Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_tools_image_is_what_its_bytes_are() {
        let gif = ToolImage::new(b"GIF89a").unwrap();
        assert_eq!((gif.media_type(), gif.data()), (ImageType::Gif, "R0lGODlh"));
        assert_eq!(
            ToolImage::new(b"<svg/>"),
            Err(ToolImageError::UnknownFormat)
        );
        let mut huge = b"GIF89a".to_vec();
        huge.resize(MAX_TOOL_IMAGE_BYTES + 1, 0);
        assert_eq!(
            ToolImage::new(&huge),
            Err(ToolImageError::TooLarge { bytes: huge.len() })
        );
        huge.pop();
        assert!(ToolImage::new(&huge).is_ok());
    }

    fn sample_round() -> Vec<Entry> {
        vec![
            Entry::User(UserEntry {
                message_id: "m1".into(),
                content: vec![
                    UserContent::Image {
                        media_type: ImageType::Png,
                        data: "iVBORw0KGgo=".into(),
                    },
                    UserContent::Text {
                        text: "有哪些笔记？".into(),
                    },
                ],
            }),
            Entry::Assistant(AssistantEntry {
                origin: Origin {
                    provider: "anthropic".into(),
                    model: "claude-sonnet-5".into(),
                    wire: Some(WireOrigin {
                        api: "anthropic.messages".into(),
                        provider: "anthropic".into(),
                        context: Some("00c0ffee00c0ffee".into()),
                    }),
                },
                content: vec![
                    AssistantContent::Reasoning(ReasoningBlock {
                        text: "list them".into(),
                        redacted: false,
                        native: Some(
                            json!({"type": "thinking", "thinking": "list them", "signature": "sig"}),
                        ),
                    }),
                    AssistantContent::ToolCall(ToolCallBlock {
                        call_id: "call_1".into(),
                        name: "list_notes".into(),
                        input: json!({}),
                        provider: Some(ProviderCall {
                            id: Some("toolu_1".into()),
                            native: None,
                        }),
                    }),
                ],
                end: RoundEnd::ToolUse,
                usage: Some(TokenUsage {
                    input: 10,
                    cache_read: 90,
                    cache_write: 0,
                    output: 20,
                    reasoning: 5,
                }),
            }),
            Entry::ToolResult(ToolResultEntry {
                call_id: "call_1".into(),
                name: "list_notes".into(),
                mutating: false,
                interactions: vec![],
                outcome: ToolOutcome::Succeeded,
                output: json!({"notes": []}),
                display: None,
                images: vec![],
                data: vec![DataPart {
                    data_type: "sources".into(),
                    payload: json!([]),
                }],
            }),
            Entry::Assistant(AssistantEntry {
                origin: Origin {
                    provider: "anthropic".into(),
                    model: "claude-sonnet-5".into(),
                    wire: None,
                },
                content: vec![AssistantContent::text("没有笔记")],
                end: RoundEnd::Interrupted {
                    reason: InterruptReason::ProviderError {
                        class: FailureClass::Overloaded,
                    },
                },
                usage: None,
            }),
        ]
    }

    #[test]
    fn entries_round_trip_through_storage() {
        let entries = sample_round();
        let stored = encode_entries(&entries);
        assert!(stored.iter().all(|entry| entry.format == ENTRY_FORMAT));
        assert_eq!(decode_entries(&stored, 0).unwrap(), entries);
    }

    #[test]
    fn the_stored_shape_is_tagged_and_readable() {
        let stored = sample_round()[3].encode();
        let value: Value = serde_json::from_str(&stored.body).unwrap();
        assert_eq!(value["kind"], "assistant");
        assert_eq!(
            value["end"],
            json!({"type": "interrupted", "reason": {"cause": "provider_error", "class": "overloaded"}})
        );
        let tool = sample_round()[1].encode();
        let value: Value = serde_json::from_str(&tool.body).unwrap();
        assert_eq!(value["content"][1]["type"], "tool_call");
        assert_eq!(value["content"][1]["provider"]["id"], "toolu_1");
        assert_eq!(value["content"][0]["native"]["signature"], "sig");
    }

    #[test]
    fn format_1_entries_upgrade_to_their_canonical_fields() {
        let stored = StoredEntry {
            format: 1,
            body: json!({
                "kind": "assistant",
                "origin": {"provider": "openai", "model": "gpt-5.6"},
                "content": [
                    {"type": "reasoning", "id": "rs_1", "pieces": [
                        {"type": "summary", "text": "first"},
                        {"type": "encrypted", "data": "x"},
                        {"type": "summary", "text": "second"}
                    ]},
                    {"type": "reasoning", "pieces": [{"type": "redacted", "data": "y"}]},
                    {"type": "text", "text": "done"},
                    {"type": "tool_call", "call_id": "call_1", "name": "list_notes", "input": {},
                     "provider_ids": {"call_id": "call_abc", "item_id": "fc_1"}}
                ],
                "end": {"type": "tool_use"}
            })
            .to_string(),
        };
        let Entry::Assistant(round) = Entry::decode(&stored, 0).unwrap() else {
            panic!("an assistant entry");
        };
        assert_eq!(round.origin.wire, None);
        assert_eq!(
            round.content,
            vec![
                AssistantContent::Reasoning(ReasoningBlock {
                    text: "firstsecond".into(),
                    redacted: false,
                    native: None,
                }),
                AssistantContent::Reasoning(ReasoningBlock {
                    text: String::new(),
                    redacted: true,
                    native: None,
                }),
                AssistantContent::text("done"),
                AssistantContent::ToolCall(ToolCallBlock {
                    call_id: "call_1".into(),
                    name: "list_notes".into(),
                    input: json!({}),
                    provider: Some(ProviderCall {
                        id: Some("call_abc".into()),
                        native: None,
                    }),
                }),
            ]
        );
        // A user entry of format 1 is format 2 already.
        let user = StoredEntry {
            format: 1,
            body: json!({"kind": "user", "message_id": "m", "content": [{"type": "text", "text": "hi"}]})
                .to_string(),
        };
        assert!(matches!(Entry::decode(&user, 0).unwrap(), Entry::User(_)));
    }

    #[test]
    fn a_result_records_its_cards_and_what_its_view_is_given() {
        let denied = Interaction::approval("i1", json!({"title": "Hello"})).with_answer(
            crate::InteractionAnswer::Approval(Verdict::Denied {
                reason: Some("三天".into()),
            }),
        );
        let mut result = ToolResultEntry {
            call_id: "call_1".into(),
            name: "save_note".into(),
            mutating: true,
            interactions: vec![denied],
            outcome: ToolOutcome::Denied,
            output: json!({"error": "declined", "reason": "三天"}),
            display: None,
            images: vec![],
            data: vec![],
        };
        assert_eq!(result.denial_reason(), Some("三天"));
        // *Not given* and `null` are two things, in storage as on the wire.
        for display in [None, Some(Value::Null), Some(json!(3))] {
            result.display = display;
            let entry = Entry::ToolResult(result.clone());
            assert_eq!(Entry::decode(&entry.encode(), 0).unwrap(), entry);
        }
    }

    #[test]
    fn a_result_recorded_by_an_earlier_version_reads() {
        let Entry::ToolResult(result) = Entry::decode(
            &StoredEntry {
                format: 2,
                body: json!({"kind": "tool_result", "call_id": "call_1", "name": "save_note",
                             "mutating": true, "asked": "approval", "outcome": "denied",
                             "output": {"error": "declined"}, "words": "三天"})
                .to_string(),
            },
            0,
        )
        .unwrap() else {
            panic!("a tool result");
        };
        assert_eq!(result.outcome, ToolOutcome::Denied);
        assert_eq!((result.interactions, result.display), (vec![], None));
    }

    #[test]
    fn unreadable_entries_fail_the_whole_run() {
        let mut stored = encode_entries(&sample_round());
        stored[2].body = "{\"kind\":\"tool_result\"".into();
        assert!(matches!(
            decode_entries(&stored, 40),
            Err(TranscriptError::Malformed { position: 42, .. })
        ));
        stored[2] = StoredEntry {
            format: 99,
            body: "{}".into(),
        };
        assert!(matches!(
            decode_entries(&stored, 0),
            Err(TranscriptError::UnsupportedFormat(99))
        ));
    }

    #[test]
    fn images_are_sniffed_by_magic_number() {
        assert_eq!(
            ImageType::sniff(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0]),
            Some(ImageType::Png)
        );
        assert_eq!(
            ImageType::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageType::Jpeg)
        );
        assert_eq!(ImageType::sniff(b"GIF89a..."), Some(ImageType::Gif));
        assert_eq!(
            ImageType::sniff(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageType::Webp)
        );
        assert_eq!(ImageType::sniff(b"<svg"), None);
        assert_eq!(ImageType::from_mime(" Image/JPEG "), Some(ImageType::Jpeg));
        assert_eq!(ImageType::from_mime("image/svg+xml"), None);
    }

    #[test]
    fn titles_come_from_the_first_line_that_says_something() {
        assert_eq!(
            derive_title("  \n 整理笔记\n第二行").as_deref(),
            Some("整理笔记")
        );
        let clipped = derive_title(&"很".repeat(40)).unwrap();
        assert_eq!(clipped.chars().count(), 30);
        assert!(clipped.ends_with('…'));
        // A line that fits keeps every character and no ellipsis.
        assert_eq!(derive_title(&"很".repeat(30)), Some("很".repeat(30)));
        assert_eq!(derive_title(" \n  "), None);
    }

    #[test]
    fn minted_call_ids_fit_every_provider() {
        let id = mint_call_id();
        assert_eq!(id.len(), 37);
        assert!(id.starts_with("call_"));
        assert!(
            id.chars()
                .all(|char| char.is_ascii_alphanumeric() || char == '_')
        );
        assert_ne!(id, mint_call_id());
    }
}
