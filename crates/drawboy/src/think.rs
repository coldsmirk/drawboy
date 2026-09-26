//! Separates inline `<think>…</think>` reasoning from the text stream (ported from purser's
//! proven implementation).
//!
//! Background: under chat completions some models **do not use** the standard
//! `reasoning_content` field and instead inline the reasoning directly in `content` as
//! `<think>…</think>` — MiniMax M3 does, and so do many Ollama-served chat templates (qwen3,
//! deepseek-r1 distills). The transport therefore delivers it as ordinary reply text. For
//! providers that declare it ([`crate::ProviderProfile::inline_think`]), the turn engine splits
//! such text back into two channels as it streams — reasoning (recorded and shown as reasoning
//! blocks, like models that use the standard field) and body. Identity on well-behaved output.

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

/// A classified text delta.
pub(crate) struct ThinkChunk {
    /// true = reasoning (the UI's thinking block); false = body.
    pub reasoning: bool,
    pub text: String,
}

/// Cross-delta streaming `<think>` splitter: `push` emits as many segments as it can already
/// attribute, holding back a trailing run that looks like an incomplete tag until next time;
/// `finish` flushes that tail at stream end.
#[derive(Default)]
pub(crate) struct ThinkStream {
    in_think: bool,
    /// Trailing run not yet attributed (may be a genuine tag prefix, e.g. `<thi`).
    pending: String,
    /// After a channel switch, eat leading whitespace: `<think>\n…\n</think>\nbody` puts a
    /// newline right after the tag; without eating it the reasoning segment and the body's start
    /// get a blank line (keep eating across multiple deltas).
    skip_leading_ws: bool,
}

impl ThinkStream {
    /// Feed a text delta; returns the segments attributable this time (possibly empty).
    pub fn push(&mut self, delta: &str) -> Vec<ThinkChunk> {
        self.pending.push_str(delta);
        let mut out = Vec::new();
        loop {
            // Earliest tag in the current buffer (look at both OPEN and CLOSE, take the earlier).
            let next = match (self.pending.find(OPEN), self.pending.find(CLOSE)) {
                (Some(open), Some(close)) => Some(if open <= close {
                    (open, OPEN)
                } else {
                    (close, CLOSE)
                }),
                (Some(open), None) => Some((open, OPEN)),
                (None, Some(close)) => Some((close, CLOSE)),
                (None, None) => None,
            };
            match next {
                Some((pos, tag)) => {
                    // Text before the tag ends the current channel; trim trailing whitespace
                    // (the newline before the tag).
                    let chunk = self.pending[..pos].trim_end().to_string();
                    self.pending = self.pending[pos + tag.len()..].to_string();
                    self.emit(&mut out, &chunk);
                    // OPEN enters reasoning, CLOSE exits (a redundant same-direction tag is a
                    // harmless idempotent switch); after switching, eat the leading whitespace.
                    self.in_think = tag == OPEN;
                    self.skip_leading_ws = true;
                }
                None => {
                    // No complete tag: hold back the trailing suspected prefix until next time,
                    // emit the rest on the current channel.
                    let keep = dangling_prefix_len(&self.pending);
                    let emit_to = self.pending.len() - keep;
                    if emit_to > 0 {
                        let chunk = self.pending[..emit_to].to_string();
                        self.pending = self.pending[emit_to..].to_string();
                        self.emit(&mut out, &chunk);
                    }
                    break;
                }
            }
        }
        out
    }

    /// Stream end: flush the tail (usually empty or an incomplete tag fragment).
    pub fn finish(&mut self) -> Option<ThinkChunk> {
        let mut out = Vec::new();
        let pending = std::mem::take(&mut self.pending);
        self.emit(&mut out, pending.trim_end());
        out.into_iter().next()
    }

    /// Emit a text segment on the current channel; after a channel switch eat leading whitespace
    /// (keep eating across deltas until real content appears) so a newline next to a tag is not
    /// rendered as a blank line; empty segments are not produced.
    fn emit(&mut self, out: &mut Vec<ThinkChunk>, text: &str) {
        let text = if self.skip_leading_ws {
            let trimmed = text.trim_start();
            if trimmed.is_empty() {
                return; // still leading whitespace, keep eating
            }
            self.skip_leading_ws = false;
            trimmed
        } else {
            text
        };
        if !text.is_empty() {
            out.push(ThinkChunk {
                reasoning: self.in_think,
                text: text.to_string(),
            });
        }
    }
}

/// Max length of a buffer tail that is a genuine prefix of `<think>` / `</think>` (complete tags
/// are handled by `find`, so only prefixes shorter than the full tag are considered). The tags
/// are all ASCII; bytes of a UTF-8 multi-byte sequence are all ≥ 0x80 and never match, so byte
/// comparison is safe and the cut point always lands on a char boundary.
fn dangling_prefix_len(buf: &str) -> usize {
    let bytes = buf.as_bytes();
    let mut best = 0;
    for tag in [OPEN, CLOSE] {
        let tag_bytes = tag.as_bytes();
        let max = (tag.len() - 1).min(bytes.len());
        for len in 1..=max {
            if bytes[bytes.len() - len..] == tag_bytes[..len] {
                best = best.max(len);
            }
        }
    }
    best
}

/// Strip all `<think>…</think>` from text in one shot, keeping only the body (reuses the
/// streaming logic for history cleanup and rendering restored sessions). Identity on text
/// without reasoning.
pub(crate) fn strip_think(text: &str) -> String {
    let mut stream = ThinkStream::default();
    let mut out = String::new();
    for chunk in stream.push(text) {
        if !chunk.reasoning {
            out.push_str(&chunk.text);
        }
    }
    if let Some(chunk) = stream.finish()
        && !chunk.reasoning
    {
        out.push_str(&chunk.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed a sequence of deltas into the splitter, collecting the merged (reasoning, body).
    fn run(deltas: &[&str]) -> (String, String) {
        let mut stream = ThinkStream::default();
        let (mut reasoning, mut body) = (String::new(), String::new());
        let mut sink = |chunk: ThinkChunk| {
            if chunk.reasoning {
                reasoning.push_str(&chunk.text);
            } else {
                body.push_str(&chunk.text);
            }
        };
        for delta in deltas {
            for chunk in stream.push(delta) {
                sink(chunk);
            }
        }
        if let Some(chunk) = stream.finish() {
            sink(chunk);
        }
        (reasoning, body)
    }

    #[test]
    fn splits_single_block() {
        let (reasoning, body) = run(&["<think>想一下</think>答案是 42"]);
        assert_eq!(reasoning, "想一下");
        assert_eq!(body, "答案是 42");
    }

    #[test]
    fn splits_tag_across_chunks() {
        let (reasoning, body) = run(&["<thi", "nk>思考", "中", "</thin", "k>正", "文"]);
        assert_eq!(reasoning, "思考中");
        assert_eq!(body, "正文");
    }

    #[test]
    fn plain_less_than_is_not_a_tag() {
        let (reasoning, body) = run(&["若 a ", "< b 则", "成立"]);
        assert_eq!(reasoning, "");
        assert_eq!(body, "若 a < b 则成立");
    }

    #[test]
    fn unclosed_think_to_end_is_reasoning() {
        let (reasoning, body) = run(&["<think>没收尾就结束了"]);
        assert_eq!(reasoning, "没收尾就结束了");
        assert_eq!(body, "");
    }

    #[test]
    fn multiple_blocks_and_blank_line_trimming() {
        let (reasoning, body) = run(&["<think>一</think>甲<think>二</think>乙"]);
        assert_eq!(reasoning, "一二");
        assert_eq!(body, "甲乙");

        let (reasoning, body) = run(&["<think>\n\n  推理过程\n</think>\n\n这是正文"]);
        assert_eq!(reasoning, "推理过程");
        assert_eq!(body, "这是正文");
    }

    #[test]
    fn no_think_is_identity() {
        assert_eq!(strip_think("纯正文，无思考"), "纯正文，无思考");
    }
}
