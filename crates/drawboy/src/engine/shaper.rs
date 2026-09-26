//! The block/step envelope around raw deltas: every text or reasoning delta rides inside an
//! id-addressed block (`b1`, `b2`, … per turn), every provider round with any output inside a
//! `step_start`/`step_end` pair — the client appends by block id, never by tail heuristics.

use crate::frame::Frame;
use crate::sink::{ClientGone, FrameSink};

/// Which kind of content block is open on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockKind {
    Text,
    Reasoning,
}

#[derive(Debug, Default)]
pub(super) struct FrameShaper {
    next_block: usize,
    open: Option<(BlockKind, String)>,
    in_step: bool,
}

impl FrameShaper {
    /// Open the round's step if it is not open yet (a round opens its step with its first
    /// output — a round that produces nothing opens none).
    pub(super) async fn ensure_step(&mut self, frames: &FrameSink) -> Result<(), ClientGone> {
        if !self.in_step {
            self.in_step = true;
            frames.send(Frame::StepStart).await?;
        }
        Ok(())
    }

    /// Close the open block, if any.
    pub(super) async fn close_block(&mut self, frames: &FrameSink) -> Result<(), ClientGone> {
        if let Some((kind, id)) = self.open.take() {
            frames
                .send(match kind {
                    BlockKind::Text => Frame::TextEnd { id },
                    BlockKind::Reasoning => Frame::ReasoningEnd { id },
                })
                .await?;
        }
        Ok(())
    }

    /// Whether a block of `kind` is the open one.
    pub(super) fn is_open(&self, kind: BlockKind) -> bool {
        self.open.as_ref().is_some_and(|(open, _)| *open == kind)
    }

    /// Emit one delta inside a block of `kind`, opening one (and the step) unless `continue_open`
    /// allows extending the block already open. Returns whether a new block was opened.
    pub(super) async fn delta(
        &mut self,
        frames: &FrameSink,
        kind: BlockKind,
        delta: String,
        continue_open: bool,
    ) -> Result<bool, ClientGone> {
        self.ensure_step(frames).await?;
        let opened = !(continue_open && self.is_open(kind));
        if opened {
            self.close_block(frames).await?;
            self.next_block += 1;
            let id = format!("b{}", self.next_block);
            frames
                .send(match kind {
                    BlockKind::Text => Frame::TextStart { id: id.clone() },
                    BlockKind::Reasoning => Frame::ReasoningStart { id: id.clone() },
                })
                .await?;
            self.open = Some((kind, id));
        }
        let id = self.open.as_ref().expect("a block is open").1.clone();
        frames
            .send(match kind {
                BlockKind::Text => Frame::TextDelta { id, delta },
                BlockKind::Reasoning => Frame::ReasoningDelta { id, delta },
            })
            .await?;
        Ok(opened)
    }

    /// Close the round's step (and its open block), if it opened one.
    pub(super) async fn end_step(&mut self, frames: &FrameSink) -> Result<(), ClientGone> {
        self.close_block(frames).await?;
        if self.in_step {
            self.in_step = false;
            frames.send(Frame::StepEnd).await?;
        }
        Ok(())
    }
}
