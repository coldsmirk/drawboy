//! The deployment's fixed vocabulary: every user-facing string the core would otherwise have to
//! invent, gathered into one host-overridable struct with English defaults (heddle passes
//! zh-CN).
//!
//! Two classes of field, documented per field:
//!
//! - **Persisted markers** enter stored transcripts (`interruption_marker`) or are recognized
//!   back OUT of them (`compaction_summary_prefix`, `compaction_ack` — [`crate::derive_ui_messages`]
//!   matches on them to render compaction seams instead of user bubbles). These must stay
//!   **stable per deployment**: changing one orphans the copies already persisted. Pick them
//!   once, at host-integration time.
//! - **Ephemeral display strings** (error templates, the default session title) may change
//!   freely.
//!
//! Everything the *model* reads — tool descriptions, placeholders, memory framing — stays
//! hardcoded English inside the crate: cross-model instruction-following is measurably more
//! reliable in English, and those strings are contract, not copy.

/// The user-facing string set. Construct with struct-update syntax over `Default::default()`;
/// error templates carry `{placeholder}` holes filled by [`Lexicon::fill`].
#[derive(Clone, Debug)]
pub struct Lexicon {
    /// Appended (on its own line) to reply text that streamed but never completed — the
    /// abort-commit's honesty marker. **Persisted** into transcripts.
    pub interruption_marker: String,
    /// Prefix of the synthetic user message a compaction writes; recognized by
    /// [`crate::derive_ui_messages`] to render a compaction seam. **Persisted** and matched on
    /// read — deployment-stable.
    pub compaction_summary_prefix: String,
    /// The synthetic assistant acknowledgement after the summary message (keeps roles
    /// alternating for strict providers); recognized and hidden on display. **Persisted** and
    /// matched on read — deployment-stable.
    pub compaction_ack: String,
    /// Session title when the first message yields none (blank, or image-only).
    pub default_session_title: String,
    /// How an inline image renders in the summarizer's plaintext transcript (the memo is
    /// written in the conversation's language, so this is user-language copy, not model
    /// contract).
    pub transcript_image_marker: String,
    /// Provider client construction failed. Holes: `{provider}`, `{error}`.
    pub error_client_init: String,
    /// The completion call failed. Hole: `{error}`.
    pub error_completion: String,
    /// The stream ended cleanly but carried no text and no tool call (a flaky relay).
    pub error_empty_completion: String,
    /// The summarizer returned an empty memo.
    pub error_empty_summary: String,
    /// The turn's final commit is failing and has moved to background retries (the host kit
    /// surfaces this before the terminal frame when the store is down).
    pub error_commit_pending: String,
}

impl Default for Lexicon {
    fn default() -> Self {
        Self {
            interruption_marker: "[reply interrupted here]".to_owned(),
            compaction_summary_prefix:
                "[Earlier conversation summary] The preceding conversation was compacted; this \
                 summary stands in for the full earlier history:\n\n"
                    .to_owned(),
            compaction_ack: "Understood — I have the context above; let's continue.".to_owned(),
            default_session_title: "New conversation".to_owned(),
            transcript_image_marker: "[image]".to_owned(),
            error_client_init: "failed to initialize the {provider} client: {error}".to_owned(),
            error_completion: "the model call failed: {error}".to_owned(),
            error_empty_completion:
                "the model returned no content (the upstream connection may be unstable, or the \
                 model unavailable) — please retry."
                    .to_owned(),
            error_empty_summary: "the compaction summary came back empty.".to_owned(),
            error_commit_pending:
                "this turn could not be saved yet (storage unavailable); the server keeps \
                 retrying in the background."
                    .to_owned(),
        }
    }
}

impl Lexicon {
    /// Fill a template's `{name}` holes. Plain replacement — templates are operator copy, not a
    /// format language.
    pub fn fill(template: &str, pairs: &[(&str, &str)]) -> String {
        let mut out = template.to_owned();
        for (name, value) in pairs {
            out = out.replace(&format!("{{{name}}}"), value);
        }
        out
    }
}

/// What the summarizer is told to do: the compactor system prompt, host-adjustable because the
/// memo's language and section expectations are deployment copy (heddle directs zh-CN memos
/// with a 「最近进展」 closing section), while the mechanism — one tool-less completion over a
/// plaintext transcript — is drawboy's.
#[derive(Clone, Debug)]
pub struct SummaryDirectives {
    /// The summarizer's system prompt. Must instruct the model to produce one standalone memo
    /// that will replace the original history.
    pub system_prompt: String,
}

impl Default for SummaryDirectives {
    fn default() -> Self {
        Self {
            system_prompt: "You are a conversation compactor. Compress the given conversation \
                            into one structured memo. The memo will replace the original history \
                            and become the model's only memory of it.\nRequirements:\n- Write in \
                            the conversation's dominant language.\n- Be as detailed as the \
                            content warrants — do not pad, and stay within the output limit.\n- \
                            Preserve: the user's goals and decisions, the resources touched \
                            (exact names, keys, and ids), changes that were proposed or applied \
                            (and their state), error diagnoses and verified conclusions (with \
                            the key evidence), pitfalls already hit, and unresolved issues.\n- \
                            End with a final section covering the latest exchange at the \
                            highest resolution.\n- Record only what the conversation actually \
                            contains; do not infer or embellish."
                .to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_replaces_named_holes() {
        let filled = Lexicon::fill(
            "failed to initialize the {provider} client: {error}",
            &[("provider", "OpenAI"), ("error", "boom")],
        );
        assert_eq!(filled, "failed to initialize the OpenAI client: boom");
    }

    #[test]
    fn defaults_are_english_and_nonempty() {
        let lexicon = Lexicon::default();
        for field in [
            &lexicon.interruption_marker,
            &lexicon.compaction_summary_prefix,
            &lexicon.compaction_ack,
            &lexicon.default_session_title,
            &lexicon.transcript_image_marker,
            &lexicon.error_client_init,
            &lexicon.error_completion,
            &lexicon.error_empty_completion,
            &lexicon.error_empty_summary,
            &lexicon.error_commit_pending,
        ] {
            assert!(!field.is_empty());
        }
        assert!(!SummaryDirectives::default().system_prompt.is_empty());
    }
}
