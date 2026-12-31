//! Replay: a transcript rendered into one provider request.
//!
//! The transcript is drawboy's record; a request is its projection for one target model. The
//! projection is deterministic and append-only between folds — the same entries always render
//! the same messages, and a new round only appends — because prompt caches and signed reasoning
//! both bind to the exact prefix a provider saw before:
//!
//! - **Native vs canonical rounds.** A round replays *natively* — its reasoning and the
//!   provider's own items (signatures, encrypted reasoning, call and item ids), under the wire
//!   origin it was recorded with — only to the model that produced it, and only inside the
//!   current turn from the last change of the tool set on (the caller's `native_from`). Every
//!   other round replays *canonically*: text and tool calls under drawboy's own call ids, which
//!   every provider accepts, and no reasoning. Dropping reasoning is only ever done from the
//!   front of the conversation (earlier turns, earlier rounds), which is what keeps later
//!   signatures valid. What one target wire makes of a native round — whether its items still
//!   match, how its ids and media must be spelled — is rig's to decide as it encodes the request
//!   (its history adaptation); drawboy decides only which rounds are offered natively.
//! - **The memo.** A fold's memo and ledger ([`FoldRecord::context_text`]) stand in for the
//!   entries before the watermark, as a user message (followed by an acknowledgement when the
//!   tail starts with a user entry, keeping roles alternating).
//! - **The context document** (the host's per-turn "now") rides the current turn's user message —
//!   or, once a fold took that message out of the context, the memo standing in for it: it
//!   reaches every request of the turn, and is never persisted.
//! - **Interruptions** render as an English note the model reads; the transcript stores only
//!   their structured cause.
//! - **Images**, a user's and a tool's, beyond the newest few — or all of them, for a model without
//!   vision — render as a placeholder; the current message's own always go, and those the model has
//!   not seen yet ([`KeptImages`]). **Tool outputs** are clipped structurally to a per-output byte
//!   budget.

use std::ops::Range;

use rig::completion::ToolDefinition;
use rig::message::{
    AssistantContent as RigContent, AssistantMessage, CallId, DocumentSourceKind, Image,
    ImageMediaType, Message, Origin as RigOrigin, Reasoning, Text, ToolCall, ToolFunction,
    ToolName, ToolResult, ToolResultContent, UserContent as RigUser,
};
use serde_json::{Value, json};

use crate::clip::clip_for_model;
use crate::compaction::{ESTIMATE_BYTES_PER_TOKEN, FoldRecord, IMAGE_TOKEN_ESTIMATE};
use crate::transcript::{
    AssistantContent, AssistantEntry, Entry, ImageType, InterruptReason, Origin, RoundEnd,
    ToolCallBlock, ToolOutcome, ToolResultEntry, UserContent,
};

/// How many inline images a turn's requests keep in all as it begins (newest first) — beyond the
/// current message's own, which always go; older ones render as a placeholder. Image bytes dwarf
/// everything else in a request, and an old screenshot has almost always served its purpose.
pub const MAX_REPLAYED_IMAGES: usize = 4;

/// How many images of the running turn's own tools its requests keep.
const MAX_TOOL_IMAGES: usize = 8;

/// How many of them go at a time, once there are more.
const TOOL_IMAGES_LET_GO: usize = 4;

/// The acknowledgement that follows the memo when the tail opens with a user message.
const MEMO_ACK: &str = "Understood — I have the earlier context above; let's continue.";

/// What a pruned image renders as.
const IMAGE_PLACEHOLDER: &str = "[image omitted from this request]";

/// What an image renders as for a model without image input.
const NO_VISION_PLACEHOLDER: &str = "[image omitted: the current model cannot view images]";

/// The name a call replays under when the model never finished naming it (it was cut off before
/// its name arrived — its recorded result says it never ran). Providers refuse an empty name.
const UNNAMED_CALL: &str = "unnamed_call";

/// The model a request is rendered for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ReplayTarget<'a> {
    /// The provider's id, as a round's origin records it.
    pub provider: &'a str,
    pub model: &'a str,
    pub vision: bool,
}

/// Everything one request renders from.
pub(crate) struct ReplayInput<'a> {
    /// The system prompt (the host's, plus drawboy's stable sections).
    pub system: &'a str,
    /// The latest fold, standing in for everything before the tail.
    pub fold: Option<&'a FoldRecord>,
    /// The model-visible tail: the entries after the watermark, the current turn included.
    pub tail: &'a [Entry],
    /// Index in `tail` of the current turn's first entry still in the context: its user entry,
    /// unless a fold took that out.
    pub turn_start: usize,
    /// Index in `tail` from which rounds may replay natively (see the module docs).
    pub native_from: usize,
    /// The per-turn context document, prepended to the current turn's user message — or appended
    /// to the memo once a fold took that message out (it reflects "now" and is never persisted).
    pub context_document: Option<&'a str>,
    pub target: ReplayTarget<'a>,
    /// Byte budget of one tool output as the model reads it.
    pub max_tool_output_bytes: usize,
}

/// Render the request messages.
pub(crate) fn replay(input: &ReplayInput<'_>) -> Vec<Message> {
    let mut messages = Vec::with_capacity(input.tail.len() + 3);
    if !input.system.trim().is_empty() {
        messages.push(Message::system(input.system));
    }
    let document = input
        .context_document
        .filter(|document| !document.trim().is_empty());
    let document_on_user = matches!(input.tail.get(input.turn_start), Some(Entry::User(_)));
    if let Some(memo) = input.fold.and_then(FoldRecord::context_text) {
        let mut content = vec![RigUser::text(memo)];
        if !document_on_user && let Some(document) = document {
            content.push(RigUser::text(document));
        }
        messages.push(Message::User { content });
        if matches!(input.tail.first(), Some(Entry::User(_))) {
            messages.push(Message::assistant(MEMO_ACK));
        }
    }

    let mut images = KeptImages::of(input.tail, input.turn_start, input.target.vision);
    // The calls of the round whose results are being collected, as replayed: a result must
    // correlate with its call exactly.
    let mut round_calls: Vec<ReplayedCall> = Vec::new();
    let mut results: Vec<RigUser> = Vec::new();
    let mut pending_note: Option<String> = None;

    let flush_results = |messages: &mut Vec<Message>,
                         results: &mut Vec<RigUser>,
                         pending_note: &mut Option<String>| {
        if !results.is_empty() {
            messages.push(Message::User {
                content: std::mem::take(results),
            });
        }
        if let Some(note) = pending_note.take() {
            messages.push(Message::assistant(note));
        }
    };

    for (index, entry) in input.tail.iter().enumerate() {
        match entry {
            Entry::User(user) => {
                flush_results(&mut messages, &mut results, &mut pending_note);
                let mut content = Vec::with_capacity(user.content.len() + 1);
                if index == input.turn_start
                    && let Some(document) = document
                {
                    content.push(RigUser::text(document));
                }
                for part in &user.content {
                    match part {
                        UserContent::Text { text } => content.push(RigUser::text(text.clone())),
                        UserContent::Image { media_type, data } => {
                            content.push(match images.next(*media_type, data) {
                                Ok(image) => RigUser::Image(image),
                                Err(placeholder) => RigUser::text(placeholder),
                            });
                        }
                    }
                }
                if content.is_empty() {
                    content.push(RigUser::text(""));
                }
                messages.push(Message::User { content });
            }
            Entry::Assistant(round) => {
                flush_results(&mut messages, &mut results, &mut pending_note);
                let native = index >= input.native_from
                    && index > input.turn_start
                    && round.origin.provider == input.target.provider
                    && round.origin.model == input.target.model;
                let (content, calls) = assistant_content(round, native);
                round_calls = calls;
                let note = end_note(&round.end);
                let origin = native.then(|| rig_origin(&round.origin)).flatten();
                if round_calls.is_empty() {
                    let mut content = content;
                    if let Some(note) = note {
                        content.push(RigContent::text(note));
                    }
                    if !content.is_empty() {
                        messages.push(assistant_message(content, origin));
                    }
                } else {
                    messages.push(assistant_message(content, origin));
                    // A note about a round that made calls follows the calls' results.
                    pending_note = note;
                }
            }
            Entry::ToolResult(result) => {
                let (call, name) = round_calls
                    .iter()
                    .find(|call| call.call_id == result.call_id)
                    .map(|call| (call.id.clone(), call.name.clone()))
                    .unwrap_or_else(|| {
                        (
                            CallId::from_wire(result.call_id.clone()),
                            tool_name(&result.name),
                        )
                    });
                results.push(RigUser::ToolResult(ToolResult {
                    call,
                    name,
                    content: result_content(result, &mut images, input.max_tool_output_bytes),
                    is_error: result.outcome != ToolOutcome::Succeeded,
                }));
            }
        }
    }
    flush_results(&mut messages, &mut results, &mut pending_note);
    messages
}

/// What a call's result says: its output within `max_output_bytes`, then its images.
fn result_content(
    result: &ToolResultEntry,
    images: &mut KeptImages,
    max_output_bytes: usize,
) -> Vec<ToolResultContent> {
    let budget = match result.outcome {
        // A denial's output is drawboy's own, bounded by the answer it carries: what the user said
        // in it always goes whole.
        ToolOutcome::Denied => usize::MAX,
        _ => max_output_bytes,
    };
    let output = ToolResultContent::text(render_output(&result.output, budget));
    std::iter::once(output)
        .chain(result.images.iter().map(
            |image| match images.next(image.media_type(), image.data()) {
                Ok(image) => ToolResultContent::Image(image),
                Err(placeholder) => ToolResultContent::text(placeholder),
            },
        ))
        .collect()
}

/// One call as a round replayed it: drawboy's id, and the id and name its result must answer
/// to.
struct ReplayedCall {
    call_id: String,
    id: CallId,
    name: ToolName,
}

/// An assistant turn: `content`, from `origin` when it replays natively.
fn assistant_message(content: Vec<RigContent>, origin: Option<RigOrigin>) -> Message {
    Message::Assistant(AssistantMessage::new(content).with_origin(origin))
}

/// A round's content as rig content, and its calls as replayed. Natively, each block carries the
/// provider's own item; canonically, reasoning stays behind and calls go under drawboy's ids.
fn assistant_content(round: &AssistantEntry, native: bool) -> (Vec<RigContent>, Vec<ReplayedCall>) {
    let with_item = |block: RigContent, item: &Option<Value>| match item {
        Some(item) if native => block.with_native(item.clone()),
        _ => block,
    };
    let mut content = Vec::with_capacity(round.content.len());
    let mut calls = Vec::new();
    for part in &round.content {
        match part {
            AssistantContent::Reasoning(block) if native => content.push(with_item(
                RigContent::Reasoning(Reasoning {
                    text: block.text.clone(),
                    redacted: block.redacted,
                    native: None,
                }),
                &block.native,
            )),
            AssistantContent::Reasoning(_) => {}
            AssistantContent::Text { text, native: item } if !text.is_empty() => {
                content.push(with_item(RigContent::Text(Text::new(text.clone())), item));
            }
            AssistantContent::Text { .. } => {}
            AssistantContent::ToolCall(call) => {
                let id = replayed_id(call, native);
                let name = tool_name(&call.name);
                // Providers take a call's arguments only as an object; a call cut off before its
                // input completed (or one whose arguments were never an object) replays as `{}` —
                // its recorded result says what became of it.
                let arguments = if call.input.is_object() {
                    call.input.clone()
                } else {
                    json!({})
                };
                let item = call
                    .provider
                    .as_ref()
                    .and_then(|provider| provider.native.clone());
                content.push(with_item(
                    RigContent::ToolCall(ToolCall::new(
                        id.clone(),
                        ToolFunction::new(name.clone(), arguments),
                    )),
                    &item,
                ));
                calls.push(ReplayedCall {
                    call_id: call.call_id.clone(),
                    id,
                    name,
                });
            }
        }
    }
    (content, calls)
}

/// The id a call replays under: natively, the provider's own, so the result correlates on the
/// provider's wire; canonically — or when the provider issued none — drawboy's.
fn replayed_id(call: &ToolCallBlock, native: bool) -> CallId {
    let provider = native
        .then_some(call.provider.as_ref())
        .flatten()
        .and_then(|provider| provider.id.clone());
    CallId::from_wire(provider.unwrap_or_else(|| call.call_id.clone()))
}

fn tool_name(name: &str) -> ToolName {
    ToolName::new(name)
        .unwrap_or_else(|_| ToolName::new(UNNAMED_CALL).expect("the placeholder is a name"))
}

/// The wire origin a native round is offered under: what rig compares against the target before
/// it keeps the round's provider items. A round recorded without one replays canonically.
fn rig_origin(origin: &Origin) -> Option<RigOrigin> {
    let wire = origin.wire.as_ref()?;
    let mut rig = RigOrigin::new(
        wire.api.clone(),
        wire.provider.clone(),
        origin.model.clone(),
    );
    rig.context = wire
        .context
        .as_ref()
        .and_then(|context| serde_json::from_value(json!(context)).ok());
    Some(rig)
}

/// The English note a round's abnormal end leaves for the model.
fn end_note(end: &RoundEnd) -> Option<String> {
    let note = match end {
        RoundEnd::Stop | RoundEnd::ToolUse => return None,
        RoundEnd::Length => "[this reply was cut off at the output token limit]",
        RoundEnd::ContentFilter => "[this reply was stopped by the provider's content filter]",
        RoundEnd::Interrupted { reason } => match reason {
            InterruptReason::ClientGone => {
                "[this reply was interrupted: the user's connection dropped]"
            }
            InterruptReason::Cancelled => "[this reply was interrupted: the user stopped it]",
            InterruptReason::Superseded => "[this reply was interrupted: a newer turn took over]",
            InterruptReason::ToolTimeout => {
                "[this reply was interrupted: a tool ran out of time; its effect may or may not have happened]"
            }
            InterruptReason::AuditUnavailable => {
                "[this reply was interrupted: the record could not be saved, so no further actions were taken]"
            }
            InterruptReason::MaxRounds => {
                "[this reply was stopped: the tool-round limit was reached]"
            }
            InterruptReason::Shutdown => "[this reply was interrupted: the server shut down]",
            InterruptReason::Internal => "[this reply was interrupted by an internal error]",
            InterruptReason::ProviderError { .. } => "[no reply: the model call failed]",
        },
    };
    Some(note.to_owned())
}

/// Which of the tail's images a request carries, met one after another in the order they stand in
/// it:
///
/// - of those from before the turn, the newest, up to [`MAX_REPLAYED_IMAGES`] with the current
///   message's own — settled as the turn begins, so nothing the turn does changes what stands
///   before it;
/// - every one of the current message's own;
/// - of those the turn's tools gave, the newest: past [`MAX_TOOL_IMAGES`] the oldest go
///   [`TOOL_IMAGES_LET_GO`] at a time, so the prefix a prompt cache holds changes once in a few
///   images and not at each. Those of the latest round always go: the model has not seen them.
///
/// None for a model without vision.
struct KeptImages {
    kept: [Range<usize>; 2],
    met: usize,
    placeholder: &'static str,
}

impl KeptImages {
    fn of(tail: &[Entry], turn_start: usize, vision: bool) -> Self {
        if !vision {
            return Self {
                kept: [0..0, 0..0],
                met: 0,
                placeholder: NO_VISION_PLACEHOLDER,
            };
        }
        let (before, turn) = tail.split_at(turn_start.min(tail.len()));
        let latest_round = turn
            .iter()
            .rposition(|entry| matches!(entry, Entry::Assistant(_)))
            .unwrap_or(turn.len());
        let (seen, unseen) = turn.split_at(latest_round);
        let (earlier, message) = (images_of(before), images_of_messages(turn));
        let (seen, unseen) = (images_of(seen) - message, images_of(unseen));
        let let_go = (seen + unseen)
            .saturating_sub(MAX_TOOL_IMAGES)
            .next_multiple_of(TOOL_IMAGES_LET_GO)
            .min(seen);
        let kept_earlier = MAX_REPLAYED_IMAGES.saturating_sub(message).min(earlier);
        let tools = earlier + message;
        Self {
            kept: [
                earlier - kept_earlier..tools,
                tools + let_go..tools + seen + unseen,
            ],
            met: 0,
            placeholder: IMAGE_PLACEHOLDER,
        }
    }

    /// The next image as the request carries it, or what stands in its place.
    fn next(&mut self, media_type: ImageType, data: &str) -> Result<Image, &'static str> {
        let index = self.met;
        self.met += 1;
        if self.kept.iter().any(|kept| kept.contains(&index)) {
            Ok(Image {
                data: DocumentSourceKind::Base64(data.to_owned()),
                media_type: Some(rig_image_type(media_type)),
                ..Image::default()
            })
        } else {
            Err(self.placeholder)
        }
    }
}

/// How many images `entries` hold.
fn images_of(entries: &[Entry]) -> usize {
    let of_results = entries.iter().map(|entry| match entry {
        Entry::ToolResult(result) => result.images.len(),
        _ => 0,
    });
    images_of_messages(entries) + of_results.sum::<usize>()
}

/// How many images the user's messages among `entries` hold.
fn images_of_messages(entries: &[Entry]) -> usize {
    entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::User(user) => Some(&user.content),
            _ => None,
        })
        .flatten()
        .filter(|part| matches!(part, UserContent::Image { .. }))
        .count()
}

fn rig_image_type(kind: ImageType) -> ImageMediaType {
    match kind {
        ImageType::Png => ImageMediaType::PNG,
        ImageType::Jpeg => ImageMediaType::JPEG,
        ImageType::Webp => ImageMediaType::WEBP,
        ImageType::Gif => ImageMediaType::GIF,
    }
}

/// A tool output as the model reads it: a bare string as its text, anything else as compact
/// JSON — clipped structurally to `budget` bytes, so it stays valid JSON.
pub(crate) fn render_output(output: &Value, budget: usize) -> String {
    let clipped = clip_for_model(output.clone(), budget);
    match clipped {
        Value::String(text) => text,
        other => serde_json::to_string(&other).expect("json values always serialize"),
    }
}

/// The local token estimate of a request: its content's serialized bytes over
/// [`ESTIMATE_BYTES_PER_TOKEN`] — each inline image at its flat estimate instead of its base64
/// length, and without the provider items native rounds carry (signatures and ciphertext, which
/// the provider does not count as the model's input).
pub(crate) fn estimate_request_tokens(messages: &[Message], tools: &[ToolDefinition]) -> u64 {
    measure(messages, tools, false) as u64 / ESTIMATE_BYTES_PER_TOKEN
}

/// The request's size in bytes as the byte budget measures it: everything it carries, the
/// provider items included, with images at their flat estimate.
pub(crate) fn request_bytes(messages: &[Message], tools: &[ToolDefinition]) -> usize {
    measure(messages, tools, true)
}

/// The base64 of each inline image a part of a user message holds, a tool result's among them.
fn inline_images(part: &RigUser) -> Vec<&str> {
    let images: Vec<&Image> = match part {
        RigUser::Image(image) => vec![image],
        RigUser::ToolResult(result) => result
            .content
            .iter()
            .filter_map(|content| match content {
                ToolResultContent::Image(image) => Some(image),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    images
        .into_iter()
        .filter_map(|image| match &image.data {
            DocumentSourceKind::Base64(data) => Some(data.as_str()),
            _ => None,
        })
        .collect()
}

fn measure(messages: &[Message], tools: &[ToolDefinition], with_items: bool) -> usize {
    let mut bytes = 0usize;
    for message in messages {
        let len = match message {
            Message::Assistant(turn) if !with_items => {
                let content: Vec<RigContent> =
                    turn.content.iter().map(RigContent::canonical).collect();
                serde_json::to_string(&content)
                    .expect("messages always serialize")
                    .len()
            }
            Message::User { content } => {
                let len = serde_json::to_string(message)
                    .expect("messages always serialize")
                    .len();
                content
                    .iter()
                    .flat_map(inline_images)
                    .fold(len, |len, data| {
                        len.saturating_sub(data.len())
                            + (IMAGE_TOKEN_ESTIMATE * ESTIMATE_BYTES_PER_TOKEN) as usize
                    })
            }
            _ => serde_json::to_string(message)
                .expect("messages always serialize")
                .len(),
        };
        bytes += len;
    }
    for tool in tools {
        bytes += tool.name.len()
            + tool.description.len()
            + serde_json::to_string(&tool.parameters)
                .expect("json values always serialize")
                .len();
    }
    bytes
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::frame::CompactionMode;
    use crate::provider::ProviderKind;
    use crate::transcript::{ProviderCall, ReasoningBlock, ToolImage, UserEntry, WireOrigin};

    fn user(text: &str) -> Entry {
        Entry::User(UserEntry {
            message_id: "m".into(),
            content: vec![UserContent::Text { text: text.into() }],
        })
    }

    fn origin(provider: &str, model: &str) -> Origin {
        Origin {
            provider: provider.into(),
            model: model.into(),
            wire: Some(WireOrigin {
                api: "openai.responses".into(),
                provider: provider.into(),
                context: Some("0123456789abcdef".into()),
            }),
        }
    }

    fn call_round(origin: Origin, reasoning: bool) -> Entry {
        let mut content = Vec::new();
        if reasoning {
            content.push(AssistantContent::Reasoning(ReasoningBlock {
                text: "look".into(),
                redacted: false,
                native: Some(json!({
                    "type": "reasoning", "id": "rs_1",
                    "summary": [{"type": "summary_text", "text": "look"}],
                    "encrypted_content": "blob",
                })),
            }));
        }
        content.push(AssistantContent::ToolCall(ToolCallBlock {
            call_id: "call_d1".into(),
            name: "list_notes".into(),
            input: json!({}),
            provider: Some(ProviderCall {
                id: Some("call_p1".into()),
                native: Some(json!({
                    "type": "function_call", "id": "fc_1", "call_id": "call_p1",
                    "name": "list_notes", "arguments": "{}",
                })),
            }),
        }));
        Entry::Assistant(AssistantEntry {
            origin,
            content,
            end: RoundEnd::ToolUse,
            usage: None,
        })
    }

    fn result() -> Entry {
        Entry::ToolResult(ToolResultEntry {
            call_id: "call_d1".into(),
            name: "list_notes".into(),
            mutating: false,
            interactions: vec![],
            outcome: ToolOutcome::Succeeded,
            output: json!({"notes": []}),
            display: None,
            images: vec![],
            data: vec![],
        })
    }

    fn input<'a>(
        tail: &'a [Entry],
        turn_start: usize,
        native_from: usize,
        kind: ProviderKind,
        model: &'a str,
    ) -> ReplayInput<'a> {
        ReplayInput {
            system: "be helpful",
            fold: None,
            tail,
            turn_start,
            native_from,
            context_document: None,
            target: ReplayTarget {
                provider: kind.id(),
                model,
                vision: true,
            },
            max_tool_output_bytes: 64 * 1024,
        }
    }

    fn turn_of(message: &Message) -> &AssistantMessage {
        let Message::Assistant(turn) = message else {
            panic!("expected an assistant message");
        };
        turn
    }

    fn call_of(message: &Message) -> &ToolCall {
        turn_of(message)
            .content
            .iter()
            .find_map(|part| match part {
                RigContent::ToolCall(call) => Some(call),
                _ => None,
            })
            .expect("a tool call")
    }

    #[test]
    fn the_current_turn_replays_natively_to_its_origin() {
        let tail = vec![
            user("list"),
            call_round(origin("openai", "gpt-5.6"), true),
            result(),
        ];
        let messages = replay(&input(&tail, 0, 0, ProviderKind::Openai, "gpt-5.6"));
        // system, user, assistant, tool results
        assert_eq!(messages.len(), 4);
        let turn = turn_of(&messages[2]);
        let origin = turn
            .origin
            .as_ref()
            .expect("a native round keeps its wire origin");
        assert_eq!(origin.api.as_str(), "openai.responses");
        assert_eq!(origin.model, "gpt-5.6");
        assert!(origin.context.is_some());
        assert!(matches!(turn.content[0], RigContent::Reasoning(_)));
        assert_eq!(
            turn.content[0].native_item().unwrap()["encrypted_content"],
            "blob"
        );
        let call = call_of(&messages[2]);
        assert_eq!(call.id.wire(), "call_p1");
        assert_eq!(turn.content[1].native_item().unwrap()["id"], "fc_1");
        let Message::User { content } = &messages[3] else {
            panic!()
        };
        let RigUser::ToolResult(result) = &content[0] else {
            panic!()
        };
        assert_eq!(result.call.wire(), "call_p1");
        assert!(!result.is_error);
    }

    #[test]
    fn earlier_turns_other_models_and_pre_change_rounds_replay_canonically() {
        let tail = vec![
            user("earlier"),
            call_round(origin("openai", "gpt-5.6"), true),
            result(),
            user("now"),
            call_round(origin("openai", "gpt-5.6"), true),
            result(),
        ];
        // An earlier turn, same model: canonical (no reasoning, drawboy's id, no item id).
        let messages = replay(&input(&tail, 3, 3, ProviderKind::Openai, "gpt-5.6"));
        let earlier = turn_of(&messages[2]);
        assert_eq!(call_of(&messages[2]).id.wire(), "call_d1");
        assert!(earlier.origin.is_none());
        assert!(
            earlier
                .content
                .iter()
                .all(|part| part.native_item().is_none())
        );
        assert!(
            !earlier
                .content
                .iter()
                .any(|part| matches!(part, RigContent::Reasoning(_)))
        );
        // The current turn: native.
        assert_eq!(call_of(&messages[5]).id.wire(), "call_p1");
        // Another model: canonical everywhere.
        let messages = replay(&input(
            &tail,
            3,
            3,
            ProviderKind::Anthropic,
            "claude-sonnet-5",
        ));
        assert_eq!(call_of(&messages[5]).id.wire(), "call_d1");
        // The tool set changed after the current turn's round: canonical.
        let messages = replay(&input(&tail, 3, 6, ProviderKind::Openai, "gpt-5.6"));
        assert_eq!(call_of(&messages[5]).id.wire(), "call_d1");
        // A round recorded without its wire origin (format 1) replays canonically.
        let mut unwired = tail.clone();
        if let Entry::Assistant(round) = &mut unwired[4] {
            round.origin.wire = None;
        }
        let messages = replay(&input(&unwired, 3, 3, ProviderKind::Openai, "gpt-5.6"));
        assert!(turn_of(&messages[5]).origin.is_none());
    }

    #[test]
    fn results_say_whether_their_call_failed() {
        let mut failed = result();
        if let Entry::ToolResult(result) = &mut failed {
            result.outcome = ToolOutcome::Denied;
        }
        let tail = vec![
            user("go"),
            call_round(origin("deepseek", "deepseek-v4-pro"), false),
            failed,
        ];
        let messages = replay(&input(
            &tail,
            0,
            0,
            ProviderKind::Deepseek,
            "deepseek-v4-pro",
        ));
        let Message::User { content } = &messages[3] else {
            panic!()
        };
        let RigUser::ToolResult(result) = &content[0] else {
            panic!()
        };
        assert!(result.is_error);
        assert_eq!(result.name, "list_notes");
    }

    #[test]
    fn what_the_user_said_in_declining_replays_whole_to_every_provider() {
        let reason = "改成三天，".repeat(400);
        let mut declined = result();
        if let Entry::ToolResult(result) = &mut declined {
            result.outcome = ToolOutcome::Denied;
            result.output = json!({"error": "declined", "reason": reason});
        }
        let tail = vec![
            user("go"),
            call_round(origin("deepseek", "deepseek-v4-pro"), false),
            declined,
        ];
        for kind in ProviderKind::ALL {
            let mut request = input(&tail, 0, 0, kind, "deepseek-v4-pro");
            // Less than the reason takes: a tool's own output would be clipped to it.
            request.max_tool_output_bytes = 200;
            let read = replay(&request)
                .iter()
                .find_map(|message| match message {
                    Message::User { content } => match &content[0] {
                        RigUser::ToolResult(result) => match &result.content[0] {
                            ToolResultContent::Text(text) => Some(text.text.clone()),
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => None,
                })
                .expect("the declined call's result");
            let read: Value = serde_json::from_str(&read).unwrap();
            assert_eq!(read["reason"], json!(reason), "{kind:?}");
        }
    }

    #[test]
    fn the_memo_leads_and_keeps_roles_alternating() {
        let fold = FoldRecord {
            at: 4,
            upto: 4,
            mode: CompactionMode::Summary,
            memo: Some("earlier work".into()),
            ledger: vec![],
        };
        let tail = vec![user("next")];
        let mut request = input(&tail, 0, 0, ProviderKind::Deepseek, "deepseek-v4-pro");
        request.fold = Some(&fold);
        let messages = replay(&request);
        assert!(matches!(messages[0], Message::System { .. }));
        let Message::User { content } = &messages[1] else {
            panic!()
        };
        let RigUser::Text(text) = &content[0] else {
            panic!()
        };
        assert!(text.text.contains("earlier work"));
        assert!(matches!(messages[2], Message::Assistant(_)));
        assert!(matches!(messages[3], Message::User { .. }));

        // A tail that starts mid-turn (a split fold) needs no acknowledgement.
        let tail = vec![
            call_round(origin("deepseek", "deepseek-v4-pro"), false),
            result(),
        ];
        let mut request = input(&tail, 0, 0, ProviderKind::Deepseek, "deepseek-v4-pro");
        request.fold = Some(&fold);
        let messages = replay(&request);
        assert!(matches!(messages[2], Message::Assistant(_)));
    }

    #[test]
    fn interruption_notes_follow_the_results_of_a_round_with_calls() {
        let mut interrupted = call_round(origin("deepseek", "deepseek-v4-pro"), false);
        if let Entry::Assistant(round) = &mut interrupted {
            round.end = RoundEnd::Interrupted {
                reason: InterruptReason::ToolTimeout,
            };
        }
        let tail = vec![user("go"), interrupted, result(), user("again")];
        let messages = replay(&input(
            &tail,
            3,
            3,
            ProviderKind::Deepseek,
            "deepseek-v4-pro",
        ));
        // system, user, assistant(call), user(result), assistant(note), user
        assert_eq!(messages.len(), 6);
        let RigContent::Text(text) = &turn_of(&messages[4]).content[0] else {
            panic!()
        };
        assert!(text.text.contains("ran out of time"));

        // A failed round with no content renders just the note.
        let failed = Entry::Assistant(AssistantEntry {
            origin: origin("deepseek", "deepseek-v4-pro"),
            content: vec![],
            end: RoundEnd::Interrupted {
                reason: InterruptReason::ProviderError {
                    class: crate::failure::FailureClass::Overloaded,
                },
            },
            usage: None,
        });
        let tail = vec![user("hi"), failed, user("again")];
        let messages = replay(&input(
            &tail,
            2,
            2,
            ProviderKind::Deepseek,
            "deepseek-v4-pro",
        ));
        assert_eq!(messages.len(), 4);
    }

    #[test]
    fn the_context_document_rides_only_the_current_user_message() {
        let tail = vec![
            user("before"),
            call_round(origin("x", "y"), false),
            result(),
            user("now"),
        ];
        let mut request = input(&tail, 3, 3, ProviderKind::Deepseek, "deepseek-v4-pro");
        request.context_document = Some("<environment>page=notes</environment>");
        let messages = replay(&request);
        let texts: Vec<Vec<String>> = messages
            .iter()
            .filter_map(|message| match message {
                Message::User { content } => Some(
                    content
                        .iter()
                        .filter_map(|part| match part {
                            RigUser::Text(text) => Some(text.text.clone()),
                            _ => None,
                        })
                        .collect(),
                ),
                _ => None,
            })
            .collect();
        assert_eq!(texts[0], vec!["before".to_owned()]);
        assert_eq!(
            texts.last().unwrap(),
            &vec![
                "<environment>page=notes</environment>".to_owned(),
                "now".to_owned()
            ]
        );

        // A fold took the turn's message out of the context mid-turn: the document rides the
        // memo that stands in for it, for the rest of the turn.
        let fold = FoldRecord {
            at: 1,
            upto: 1,
            mode: CompactionMode::Summary,
            memo: Some("the user asked for notes".into()),
            ledger: vec![],
        };
        let tail = vec![
            call_round(origin("deepseek", "deepseek-v4-pro"), false),
            result(),
        ];
        let mut request = input(&tail, 0, 2, ProviderKind::Deepseek, "deepseek-v4-pro");
        request.fold = Some(&fold);
        request.context_document = Some("<environment>page=notes</environment>");
        let messages = replay(&request);
        let Message::User { content } = &messages[1] else {
            panic!("the memo follows the system prompt")
        };
        let texts: Vec<&str> = content
            .iter()
            .filter_map(|part| match part {
                RigUser::Text(text) => Some(text.text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 2);
        assert!(texts[0].contains("the user asked for notes"));
        assert_eq!(texts[1], "<environment>page=notes</environment>");
    }

    #[test]
    fn images_beyond_the_newest_and_for_blind_models_become_placeholders() {
        let image_user = |count: usize| {
            Entry::User(UserEntry {
                message_id: "m".into(),
                content: (0..count)
                    .map(|_| UserContent::Image {
                        media_type: ImageType::Png,
                        data: "AAAA".into(),
                    })
                    .collect(),
            })
        };
        let tail = vec![
            image_user(3),
            Entry::Assistant(AssistantEntry {
                origin: origin("openai", "gpt-5.6"),
                content: vec![AssistantContent::text("ok")],
                end: RoundEnd::Stop,
                usage: None,
            }),
            image_user(3),
        ];
        let count = |messages: &[Message]| {
            messages
                .iter()
                .filter_map(|message| match message {
                    Message::User { content } => Some(
                        content
                            .iter()
                            .filter(|part| matches!(part, RigUser::Image(_)))
                            .count(),
                    ),
                    _ => None,
                })
                .sum::<usize>()
        };
        let request = input(&tail, 2, 2, ProviderKind::Openai, "gpt-5.6");
        assert_eq!(count(&replay(&request)), MAX_REPLAYED_IMAGES);
        let mut blind = input(&tail, 2, 2, ProviderKind::Deepseek, "deepseek-v4-pro");
        blind.target.vision = false;
        assert_eq!(count(&replay(&blind)), 0);

        // The current message's images all go, however many — only earlier ones are pruned.
        let tail = vec![
            image_user(3),
            Entry::Assistant(AssistantEntry {
                origin: origin("openai", "gpt-5.6"),
                content: vec![AssistantContent::text("ok")],
                end: RoundEnd::Stop,
                usage: None,
            }),
            image_user(8),
        ];
        let messages = replay(&input(&tail, 2, 2, ProviderKind::Openai, "gpt-5.6"));
        assert_eq!(count(&messages), 8);
        let Some(Message::User { content }) = messages.last() else {
            panic!("the current message comes last")
        };
        assert!(content.iter().all(|part| matches!(part, RigUser::Image(_))));
    }

    /// A round of one call, and its result with `images`.
    fn drawing_round(images: usize) -> [Entry; 2] {
        let Entry::ToolResult(result) = result() else {
            unreachable!("a result")
        };
        [
            call_round(origin("openai", "gpt-5.6"), false),
            Entry::ToolResult(ToolResultEntry {
                images: vec![ToolImage::new(b"GIF89a").unwrap(); images],
                ..result
            }),
        ]
    }

    /// What stands for each image of the results, in order: `true` for one that is carried.
    fn carried(messages: &[Message]) -> Vec<bool> {
        messages
            .iter()
            .filter_map(|message| match message {
                Message::User { content } => Some(content),
                _ => None,
            })
            .flatten()
            .filter_map(|part| match part {
                RigUser::ToolResult(result) => Some(&result.content[1..]),
                _ => None,
            })
            .flatten()
            .map(|part| match part {
                ToolResultContent::Image(_) => true,
                other => {
                    assert_eq!(other.as_text(), Some(IMAGE_PLACEHOLDER));
                    false
                }
            })
            .collect()
    }

    #[test]
    fn a_tools_images_stand_beside_its_output() {
        let mut tail = vec![user("draw it")];
        tail.extend(drawing_round(1));
        let messages = replay(&input(&tail, 0, 1, ProviderKind::Openai, "gpt-5.6"));
        let Some(Message::User { content }) = messages.last() else {
            panic!("the result comes last")
        };
        let [RigUser::ToolResult(result)] = &content[..] else {
            panic!("one result: {content:?}")
        };
        assert_eq!(result.content[0].as_text(), Some(r#"{"notes":[]}"#));
        assert!(matches!(
            &result.content[1..],
            [ToolResultContent::Image(Image {
                media_type: Some(ImageMediaType::GIF),
                ..
            })]
        ));

        let mut blind = input(&tail, 0, 1, ProviderKind::Openai, "gpt-5.6");
        blind.target.vision = false;
        let messages = replay(&blind);
        let Some(Message::User { content }) = messages.last() else {
            panic!("the result comes last")
        };
        let [RigUser::ToolResult(result)] = &content[..] else {
            panic!("one result: {content:?}")
        };
        assert_eq!(result.content[1].as_text(), Some(NO_VISION_PLACEHOLDER));
    }

    #[test]
    fn a_turn_lets_its_tools_older_images_go_a_few_at_a_time() {
        let mut tail = vec![user("draw it")];
        let mut left_out = Vec::new();
        for _ in 0..MAX_TOOL_IMAGES + 2 * TOOL_IMAGES_LET_GO {
            tail.extend(drawing_round(1));
            let carried = carried(&replay(&input(&tail, 0, 1, ProviderKind::Openai, "m")));
            let omitted = carried.iter().filter(|carried| !**carried).count();
            assert!(carried[omitted..].iter().all(|carried| *carried));
            left_out.push(omitted);
        }
        assert_eq!(left_out, [0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 4, 4, 8, 8, 8, 8]);

        // Those of the latest round all go: the model has not seen them.
        let mut tail = vec![user("draw it")];
        tail.extend(drawing_round(3));
        tail.extend(drawing_round(MAX_TOOL_IMAGES + 1));
        let carried = carried(&replay(&input(&tail, 0, 1, ProviderKind::Openai, "m")));
        assert_eq!(carried.iter().filter(|carried| !**carried).count(), 3);
    }

    #[test]
    fn a_new_turn_keeps_the_newest_images_of_the_ones_before() {
        let mut tail = vec![user("draw it")];
        tail.extend(drawing_round(MAX_REPLAYED_IMAGES + 2));
        tail.push(user("again"));
        let before = carried(&replay(&input(&tail, 3, 3, ProviderKind::Openai, "m")));
        assert_eq!(before, [false, false, true, true, true, true]);

        // What the turn draws leaves them as they stand.
        tail.extend(drawing_round(1));
        let during = carried(&replay(&input(&tail, 3, 4, ProviderKind::Openai, "m")));
        assert_eq!(during[..before.len()], before);
        assert_eq!(during[before.len()..], [true]);
    }

    #[test]
    fn outputs_render_as_text_or_compact_json_within_budget() {
        assert_eq!(render_output(&json!("plain text"), 1024), "plain text");
        assert_eq!(render_output(&json!({"a": 1}), 1024), "{\"a\":1}");
        let big = json!({"rows": (0..2000).map(|index| json!({"id": index})).collect::<Vec<_>>()});
        let rendered = render_output(&big, 2048);
        assert!(rendered.len() < 2048 + 256);
        assert!(serde_json::from_str::<Value>(&rendered).is_ok());
    }

    #[test]
    fn estimates_count_images_flat() {
        let image = Image {
            data: DocumentSourceKind::Base64("A".repeat(400_000)),
            media_type: Some(ImageMediaType::PNG),
            ..Image::default()
        };
        let of_a_tool = RigUser::ToolResult(ToolResult {
            call: CallId::from_wire("call_1"),
            name: tool_name("draw"),
            content: vec![ToolResultContent::Image(image.clone())],
            is_error: false,
        });
        for part in [RigUser::Image(image), of_a_tool] {
            let tokens = estimate_request_tokens(
                &[Message::User {
                    content: vec![part],
                }],
                &[],
            );
            assert!(tokens >= IMAGE_TOKEN_ESTIMATE, "{tokens}");
            assert!(tokens < IMAGE_TOKEN_ESTIMATE + 100, "{tokens}");
        }
    }

    #[test]
    fn the_estimate_leaves_provider_items_out_and_the_byte_budget_keeps_them() {
        let tail = vec![
            user("list"),
            call_round(origin("openai", "gpt-5.6"), true),
            result(),
        ];
        let native = replay(&input(&tail, 0, 0, ProviderKind::Openai, "gpt-5.6"));
        let canonical = replay(&input(&tail, 0, 3, ProviderKind::Openai, "gpt-5.6"));
        assert!(request_bytes(&native, &[]) > request_bytes(&canonical, &[]));
        assert!(
            estimate_request_tokens(&native, &[])
                <= request_bytes(&native, &[]) as u64 / ESTIMATE_BYTES_PER_TOKEN
        );
    }
}
