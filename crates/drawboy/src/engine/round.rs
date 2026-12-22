//! One provider round's stream, consumed into protocol frames and the round's content.
//!
//! The content is built in lockstep with the frames — every block the client sees is one content
//! item, in the same order — which is what makes the round's transcript entry derive back into
//! exactly the parts the live stream produced.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::engine::shaper::{BlockKind, FrameShaper};
use crate::failure::ProviderFailure;
use crate::frame::Frame;
use crate::sink::{ClientGone, FrameSink};
use crate::think::ThinkStream;
use crate::transcript::{
    AssistantContent, ReasoningBlock, ToolCallBlock, WireOrigin, mint_call_id,
};
use crate::transport::{RoundEvent, RoundFinish};
use crate::usage::TokenUsage;

/// The key inline `<think>` reasoning is tracked under (it has no provider correlator).
const INLINE_THINK_KEY: &str = "inline-think";

/// A round's stream, consumed so far.
pub(super) struct RoundBuilder {
    inline_think: bool,
    think: ThinkStream,
    pub(super) content: Vec<AssistantContent>,
    /// The content item (and the stream part) the open text block writes to.
    open_text: Option<(usize, String)>,
    /// The stream part the latest text arrived on (where the `<think>` splitter's tail goes).
    last_text: String,
    /// Text parts by stream key → content index of the part's block (where its provider item
    /// lands when the part ends).
    texts: HashMap<String, usize>,
    /// The content item (and the reasoning key) the open reasoning block writes to.
    open_reasoning: Option<(usize, String)>,
    /// Reasoning items by stream key → content index of the item's latest block.
    reasoning: HashMap<String, usize>,
    /// Tool calls by stream key → drawboy call id and content index. A call takes its content
    /// slot at its first sighting, so the content keeps the order the client saw.
    calls: HashMap<String, (String, usize)>,
    /// Keys of calls that began streaming and have not completed.
    unfinished: HashSet<String>,
    pub(super) finished: bool,
    pub(super) finish: Option<RoundFinish>,
    pub(super) usage: Option<TokenUsage>,
    /// The wire the round came over, as the provider's terminal record named it.
    pub(super) wire: Option<WireOrigin>,
    /// The first failure the stream reported.
    pub(super) failure: Option<ProviderFailure>,
    /// Whether any frame of this round reached the client — a retry is only ever attempted
    /// before that.
    pub(super) emitted: bool,
}

impl RoundBuilder {
    pub(super) fn new(inline_think: bool) -> Self {
        Self {
            inline_think,
            think: ThinkStream::default(),
            content: Vec::new(),
            open_text: None,
            last_text: String::new(),
            texts: HashMap::new(),
            open_reasoning: None,
            reasoning: HashMap::new(),
            calls: HashMap::new(),
            unfinished: HashSet::new(),
            finished: false,
            finish: None,
            usage: None,
            wire: None,
            failure: None,
            emitted: false,
        }
    }

    /// The round's tool calls, in call order.
    pub(super) fn tool_calls(&self) -> Vec<ToolCallBlock> {
        self.content
            .iter()
            .filter_map(|content| match content {
                AssistantContent::ToolCall(call) => Some(call.clone()),
                _ => None,
            })
            .collect()
    }

    /// Whether the round produced nothing visible (hidden reasoning alone counts as nothing).
    pub(super) fn is_empty(&self) -> bool {
        !self.content.iter().any(AssistantContent::is_visible)
    }

    /// Whether a call began streaming and never completed.
    pub(super) fn has_unfinished_calls(&self) -> bool {
        !self.unfinished.is_empty()
    }

    pub(super) async fn apply(
        &mut self,
        event: RoundEvent,
        frames: &FrameSink,
        shaper: &mut FrameShaper,
    ) -> Result<(), ClientGone> {
        match event {
            RoundEvent::Text { key, text } => {
                self.last_text.clone_from(&key);
                if self.inline_think {
                    for chunk in self.think.push(&text) {
                        if chunk.reasoning {
                            self.reasoning_text(INLINE_THINK_KEY, chunk.text, frames, shaper)
                                .await?;
                        } else {
                            self.body_text(&key, chunk.text, frames, shaper).await?;
                        }
                    }
                } else if !text.is_empty() {
                    self.body_text(&key, text, frames, shaper).await?;
                }
            }
            RoundEvent::TextEnd { key, native } => {
                // Text split out of `<think>` is no longer what the provider's item holds: it
                // replays from its own fields.
                if !self.inline_think
                    && let Some(&index) = self.texts.get(&key)
                    && let AssistantContent::Text { native: slot, .. } = &mut self.content[index]
                {
                    *slot = native;
                }
            }
            RoundEvent::ReasoningDelta { key, text } => {
                if !text.is_empty() {
                    self.reasoning_text(&key, text, frames, shaper).await?;
                }
            }
            RoundEvent::Reasoning { key, block } => {
                self.reasoning_block(key, block, frames, shaper).await?
            }
            RoundEvent::ToolCallStart { key, name } => {
                if !self.calls.contains_key(&key) {
                    self.begin_call(key, name, frames, shaper).await?;
                }
            }
            RoundEvent::ToolCallDelta { key, delta } => {
                let id = match self.calls.get(&key) {
                    Some((id, _)) => id.clone(),
                    None => self.begin_call(key, String::new(), frames, shaper).await?,
                };
                self.send(
                    frames,
                    Frame::ToolInputDelta {
                        tool_call_id: id,
                        delta,
                    },
                )
                .await?;
            }
            RoundEvent::ToolCall {
                key,
                name,
                input,
                provider,
            } => {
                let (id, index) = match self.calls.get(&key) {
                    Some((id, index)) => (id.clone(), *index),
                    None => {
                        self.boundary(frames, shaper).await?;
                        let id = mint_call_id();
                        self.content.push(AssistantContent::ToolCall(ToolCallBlock {
                            call_id: id.clone(),
                            name: String::new(),
                            input: Value::Null,
                            provider: None,
                        }));
                        let index = self.content.len() - 1;
                        self.calls.insert(key.clone(), (id.clone(), index));
                        (id, index)
                    }
                };
                self.unfinished.remove(&key);
                self.content[index] = AssistantContent::ToolCall(ToolCallBlock {
                    call_id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                    provider,
                });
                self.send(
                    frames,
                    Frame::ToolInputAvailable {
                        tool_call_id: id,
                        name,
                        input,
                    },
                )
                .await?;
            }
            RoundEvent::Finished {
                finish,
                usage,
                origin,
            } => {
                self.finished = true;
                self.finish = finish;
                self.usage = usage;
                self.wire = origin;
            }
            RoundEvent::Failed(failure) => {
                self.failure.get_or_insert(failure);
            }
        }
        Ok(())
    }

    /// The stream ended: flush the `<think>` splitter's tail and close the open block (the step
    /// stays open until the round's tool calls settle).
    pub(super) async fn close(
        &mut self,
        frames: &FrameSink,
        shaper: &mut FrameShaper,
    ) -> Result<(), ClientGone> {
        if self.inline_think
            && let Some(chunk) = self.think.finish()
        {
            if chunk.reasoning {
                self.reasoning_text(INLINE_THINK_KEY, chunk.text, frames, shaper)
                    .await?;
            } else {
                let key = self.last_text.clone();
                self.body_text(&key, chunk.text, frames, shaper).await?;
            }
        }
        self.open_text = None;
        self.open_reasoning = None;
        shaper.close_block(frames).await
    }

    /// A call seen streaming before it completed: it takes its content slot now (its input
    /// arrives with the completion) and is announced to the client.
    async fn begin_call(
        &mut self,
        key: String,
        name: String,
        frames: &FrameSink,
        shaper: &mut FrameShaper,
    ) -> Result<String, ClientGone> {
        self.boundary(frames, shaper).await?;
        let id = mint_call_id();
        self.content.push(AssistantContent::ToolCall(ToolCallBlock {
            call_id: id.clone(),
            name: name.clone(),
            input: Value::Null,
            provider: None,
        }));
        self.calls
            .insert(key.clone(), (id.clone(), self.content.len() - 1));
        self.unfinished.insert(key);
        self.send(
            frames,
            Frame::ToolInputStart {
                tool_call_id: id.clone(),
                name,
            },
        )
        .await?;
        Ok(id)
    }

    async fn send(&mut self, frames: &FrameSink, frame: Frame) -> Result<(), ClientGone> {
        self.emitted = true;
        frames.send(frame).await
    }

    /// Close the open block before a tool call (a call sits between blocks).
    async fn boundary(
        &mut self,
        frames: &FrameSink,
        shaper: &mut FrameShaper,
    ) -> Result<(), ClientGone> {
        self.emitted = true;
        shaper.ensure_step(frames).await?;
        self.open_text = None;
        self.open_reasoning = None;
        shaper.close_block(frames).await
    }

    async fn body_text(
        &mut self,
        key: &str,
        text: String,
        frames: &FrameSink,
        shaper: &mut FrameShaper,
    ) -> Result<(), ClientGone> {
        if text.is_empty() {
            return Ok(());
        }
        self.emitted = true;
        let continuing = self.open_text.as_ref().is_some_and(|(_, open)| open == key)
            && shaper.is_open(BlockKind::Text);
        shaper
            .delta(frames, BlockKind::Text, text.clone(), continuing)
            .await?;
        match self.open_text.as_ref().filter(|_| continuing) {
            Some((index, _)) => {
                if let AssistantContent::Text { text: body, .. } = &mut self.content[*index] {
                    body.push_str(&text);
                }
            }
            None => {
                self.content.push(AssistantContent::text(text));
                let index = self.content.len() - 1;
                self.texts.insert(key.to_owned(), index);
                self.open_text = Some((index, key.to_owned()));
                self.open_reasoning = None;
            }
        }
        Ok(())
    }

    async fn reasoning_text(
        &mut self,
        key: &str,
        text: String,
        frames: &FrameSink,
        shaper: &mut FrameShaper,
    ) -> Result<(), ClientGone> {
        if text.is_empty() {
            return Ok(());
        }
        self.emitted = true;
        let continuing = self
            .open_reasoning
            .as_ref()
            .is_some_and(|(_, open)| open == key)
            && shaper.is_open(BlockKind::Reasoning);
        shaper
            .delta(frames, BlockKind::Reasoning, text.clone(), continuing)
            .await?;
        let index = if continuing {
            self.open_reasoning.as_ref().expect("checked").0
        } else {
            self.content
                .push(AssistantContent::Reasoning(ReasoningBlock::default()));
            let index = self.content.len() - 1;
            self.reasoning.insert(key.to_owned(), index);
            self.open_reasoning = Some((index, key.to_owned()));
            self.open_text = None;
            index
        };
        if let AssistantContent::Reasoning(block) = &mut self.content[index] {
            block.text.push_str(&text);
        }
        Ok(())
    }

    /// A complete reasoning item. It replaces what its deltas streamed (the provider's block is
    /// authoritative — its signature and encrypted payload are what a replay needs); an item that
    /// streamed no deltas is shown whole, if it has readable text at all.
    async fn reasoning_block(
        &mut self,
        key: String,
        block: ReasoningBlock,
        frames: &FrameSink,
        shaper: &mut FrameShaper,
    ) -> Result<(), ClientGone> {
        if let Some(&index) = self.reasoning.get(&key) {
            self.content[index] = AssistantContent::Reasoning(block);
            return Ok(());
        }
        let text = block.text.clone();
        if text.is_empty() {
            // Redacted or omitted reasoning: nothing to show, but a same-model replay needs it.
            self.content.push(AssistantContent::Reasoning(block));
            self.reasoning.insert(key, self.content.len() - 1);
            return Ok(());
        }
        self.emitted = true;
        shaper
            .delta(frames, BlockKind::Reasoning, text, false)
            .await?;
        self.content.push(AssistantContent::Reasoning(block));
        let index = self.content.len() - 1;
        self.reasoning.insert(key.clone(), index);
        self.open_reasoning = Some((index, key));
        self.open_text = None;
        Ok(())
    }
}
