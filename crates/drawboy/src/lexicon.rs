//! The deployment's user-facing vocabulary: every display string the server produces, gathered into
//! one host-overridable struct — English by default, with a shipped Simplified Chinese pack
//! ([`Lexicon::zh_cn`]).
//!
//! Nothing here is ever persisted or matched back out of stored data — transcripts record
//! structure (an interruption's cause, a fold's position), never display copy — so every field may
//! change at any time. Everything the *model* reads (tool descriptions, markers, memo framing)
//! stays hardcoded English inside the crate: those strings are contract, not copy.

use crate::failure::FailureClass;

/// The user-facing string set. Construct with struct-update syntax over `Default::default()`.
#[derive(Clone, Debug)]
pub struct Lexicon {
    /// Session title when the first message yields none (blank, or image-only).
    pub default_session_title: String,
    /// Display text for a turn that failed on its provider request, per failure class.
    pub failures: FailureMessages,
    /// The turn's final commit is failing and has moved to background retries.
    pub commit_pending: String,
    /// The turn's final commit was refused by storage; what its checkpoints recorded stands.
    pub commit_failed: String,
}

/// Display text per [`FailureClass`] — shown as the `error` frame's `message`.
#[derive(Clone, Debug)]
pub struct FailureMessages {
    pub context_overflow: String,
    pub rate_limited: String,
    pub overloaded: String,
    pub server_error: String,
    pub timeout: String,
    pub network: String,
    pub authentication: String,
    pub permission_denied: String,
    pub quota_exceeded: String,
    pub invalid_request: String,
    pub content_filtered: String,
    pub empty_response: String,
    pub truncated: String,
    pub other: String,
}

impl Default for FailureMessages {
    fn default() -> Self {
        Self {
            context_overflow: "The conversation no longer fits the model's context window. \
                               Compact it and try again."
                .to_owned(),
            rate_limited: "The model provider is rate-limiting requests. Please try again \
                           shortly."
                .to_owned(),
            overloaded: "The model provider is overloaded. Please try again shortly.".to_owned(),
            server_error: "The model provider had an internal error. Please try again.".to_owned(),
            timeout: "The model provider stopped responding. Please try again.".to_owned(),
            network: "The connection to the model provider failed. Please try again.".to_owned(),
            authentication: "The model provider rejected the configured credentials.".to_owned(),
            permission_denied: "The configured credentials have no access to this model."
                .to_owned(),
            quota_exceeded: "The model provider account is out of quota or credit.".to_owned(),
            invalid_request: "The model provider rejected the request.".to_owned(),
            content_filtered: "The model provider's content filter blocked this reply.".to_owned(),
            empty_response: "The model returned no content. Please try again.".to_owned(),
            truncated: "The model's reply was cut off by the connection. Please try again."
                .to_owned(),
            other: "The model call failed.".to_owned(),
        }
    }
}

impl Default for Lexicon {
    fn default() -> Self {
        Self {
            default_session_title: "New conversation".to_owned(),
            failures: FailureMessages::default(),
            commit_pending: "This turn could not be saved yet (storage unavailable); the server \
                             keeps retrying in the background."
                .to_owned(),
            commit_failed: "The end of this turn could not be saved; the conversation keeps \
                            everything recorded before it."
                .to_owned(),
        }
    }
}

impl Lexicon {
    /// The Simplified Chinese pack.
    pub fn zh_cn() -> Self {
        let text = str::to_owned;
        Self {
            default_session_title: text("新对话"),
            failures: FailureMessages {
                context_overflow: text("对话已超出模型的上下文窗口，请压缩后重试。"),
                rate_limited: text("模型服务正在限流，请稍后重试。"),
                overloaded: text("模型服务繁忙，请稍后重试。"),
                server_error: text("模型服务内部出错，请重试。"),
                timeout: text("模型服务无响应，请重试。"),
                network: text("无法连接模型服务，请重试。"),
                authentication: text("模型服务拒绝了当前配置的凭据。"),
                permission_denied: text("当前凭据无权使用该模型。"),
                quota_exceeded: text("模型服务账户的额度或余额已用尽。"),
                invalid_request: text("模型服务拒绝了本次请求。"),
                content_filtered: text("模型服务的内容审核拦截了这条回复。"),
                empty_response: text("模型没有返回任何内容，请重试。"),
                truncated: text("模型的回复因连接中断而不完整，请重试。"),
                other: text("模型调用失败。"),
            },
            commit_pending: text("本轮暂未保存（存储不可用），服务器会在后台持续重试。"),
            commit_failed: text("本轮末尾的内容未能保存；此前已记录的内容均保留在对话中。"),
        }
    }

    /// The display text for a provider failure of `class`.
    pub fn failure_message(&self, class: FailureClass) -> &str {
        let messages = &self.failures;
        match class {
            FailureClass::ContextOverflow => &messages.context_overflow,
            FailureClass::RateLimited => &messages.rate_limited,
            FailureClass::Overloaded => &messages.overloaded,
            FailureClass::ServerError => &messages.server_error,
            FailureClass::Timeout => &messages.timeout,
            FailureClass::Network => &messages.network,
            FailureClass::Authentication => &messages.authentication,
            FailureClass::PermissionDenied => &messages.permission_denied,
            FailureClass::QuotaExceeded => &messages.quota_exceeded,
            FailureClass::InvalidRequest => &messages.invalid_request,
            FailureClass::ContentFiltered => &messages.content_filtered,
            FailureClass::EmptyResponse => &messages.empty_response,
            FailureClass::Truncated => &messages.truncated,
            FailureClass::Other => &messages.other,
        }
    }
}

/// What the summarizer is told about style: the memo's language and section expectations are
/// deployment copy (heddle directs zh-CN memos), while the mechanism — one tool-less completion
/// over a plaintext transcript, with drawboy's own framing for updates and split turns — is
/// drawboy's.
#[derive(Clone, Debug)]
pub struct SummaryDirectives {
    /// The summarizer's system prompt: instruct it to produce one standalone memo that will
    /// replace the original history.
    pub system_prompt: String,
}

impl Default for SummaryDirectives {
    fn default() -> Self {
        Self {
            system_prompt: "You are a conversation compactor. Compress the given conversation \
                            into one structured memo that will replace the original history and \
                            become the assistant's only memory of it.\n\
                            Requirements:\n\
                            - Write in the conversation's dominant language.\n\
                            - Use these sections: Goal; Constraints & preferences; Progress (done, \
                            in progress, blocked); Key decisions (with rationale); Resources \
                            touched (exact names, keys, and ids); Open issues; Latest exchange.\n\
                            - Preserve error diagnoses and verified conclusions with their key \
                            evidence, and pitfalls already hit.\n\
                            - The Latest exchange section covers the most recent request and its \
                            state at the highest resolution.\n\
                            - Be as detailed as the content warrants, without padding.\n\
                            - Record only what the conversation contains; never infer or \
                            embellish."
                .to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_failure_class_has_display_text_in_every_pack() {
        for lexicon in [Lexicon::default(), Lexicon::zh_cn()] {
            check(&lexicon);
        }
        assert!(!SummaryDirectives::default().system_prompt.is_empty());
    }

    fn check(lexicon: &Lexicon) {
        for class in [
            FailureClass::ContextOverflow,
            FailureClass::RateLimited,
            FailureClass::Overloaded,
            FailureClass::ServerError,
            FailureClass::Timeout,
            FailureClass::Network,
            FailureClass::Authentication,
            FailureClass::PermissionDenied,
            FailureClass::QuotaExceeded,
            FailureClass::InvalidRequest,
            FailureClass::ContentFiltered,
            FailureClass::EmptyResponse,
            FailureClass::Truncated,
            FailureClass::Other,
        ] {
            assert!(!lexicon.failure_message(class).is_empty(), "{class:?}");
        }
        assert!(!lexicon.default_session_title.is_empty());
        assert!(!lexicon.commit_pending.is_empty());
        assert!(!lexicon.commit_failed.is_empty());
    }
}
