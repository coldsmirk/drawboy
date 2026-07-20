//! History compaction: compress older exchanges into one structured memo so long-running
//! conversations keep fitting the model's context window.
//!
//! The memo is produced by one non-streaming, tool-less completion over a plaintext transcript:
//! the summarizer never sees the raw provider messages, so oversized tool results and images can
//! be clipped without touching the real history. Assembly of the compacted history (summary +
//! acknowledgement + kept tail) lives in [`crate::history::build_compacted_history`]; the
//! *decision* to compact (thresholds, manual trigger) belongs to the host kit. What the
//! summarizer is told — language, section expectations — is the host's
//! [`SummaryDirectives`](crate::SummaryDirectives).

use std::time::Duration;

use rig::client::CompletionClient;
use rig::completion::Prompt;
use rig::message::Message;

use crate::AssistantError;
use crate::config::AssistantConfig;
use crate::history::transcript;
use crate::lexicon::{Lexicon, SummaryDirectives};
use crate::provider::with_provider_client;
use crate::think::strip_think;

/// Bound on the whole summarization round trip — a long transcript is one big request, but a
/// wedged provider must not hold the compaction (and with it the turn's SSE stream) forever.
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(120);

/// Low temperature: a memo wants fidelity, not creativity.
const SUMMARY_TEMPERATURE: f64 = 0.2;

/// Output ceiling for the memo.
const SUMMARY_MAX_TOKENS: u64 = 10_000;

/// Summarize `history` into the compaction memo. The caller decides what slice to feed and what
/// to do with the result ([`crate::history::build_compacted_history`]); a failure here leaves
/// the history untouched — callers fall back to hard truncation.
pub async fn summarize_history(
    config: &AssistantConfig,
    directives: &SummaryDirectives,
    history: &[Message],
    lexicon: &Lexicon,
) -> Result<String, AssistantError> {
    let transcript = transcript(history, lexicon);
    with_provider_client!(config.kind, ProviderClient => {
        let mut client_builder = <ProviderClient>::builder().api_key(config.api_key.clone());
        if let Some(url) = config.base_url.as_deref() {
            client_builder = client_builder.base_url(url);
        }
        let client = client_builder.build().map_err(|error| {
            AssistantError::Provider(Lexicon::fill(&lexicon.error_client_init, &[
                ("provider", config.kind.label()),
                ("error", &error.to_string()),
            ]))
        })?;

        let mut agent_builder = client
            .agent(&config.model)
            .preamble(&directives.system_prompt)
            .max_tokens(SUMMARY_MAX_TOKENS);
        if crate::agent::sends_temperature(config) {
            agent_builder = agent_builder.temperature(SUMMARY_TEMPERATURE);
        }
        if let Some(params) = config.kind.extra_request_params(config.effective_context_window()) {
            agent_builder = agent_builder.additional_params(params);
        }

        match tokio::time::timeout(SUMMARY_TIMEOUT, agent_builder.build().prompt(transcript)).await
        {
            Ok(Ok(memo)) => {
                // Models that inline `<think>` would otherwise leak reasoning into the memo.
                let memo = strip_think(&memo).trim().to_owned();
                if memo.is_empty() {
                    Err(AssistantError::Provider(lexicon.error_empty_summary.clone()))
                } else {
                    Ok(memo)
                }
            }
            Ok(Err(error)) => Err(AssistantError::Provider(Lexicon::fill(
                &lexicon.error_completion,
                &[("error", &error.to_string())],
            ))),
            Err(_) => Err(AssistantError::Stalled(SUMMARY_TIMEOUT.as_secs())),
        }
    })
}
