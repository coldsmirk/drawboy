//! A host's own "no": why it refuses a turn, in its code and its words.

use std::error::Error;
use std::fmt;
use std::time::Duration;

/// Why a host refuses a turn, or could not say.
///
/// A refusal is the host's own answer: its `code` is the host's, none of drawboy's, and its
/// `message` is written for whoever reads it, shown as it stands. Any error converts into one as
/// well ([`Self::unavailable`]), so a hook reads its database with `?`: the caller is told
/// `503 host_unavailable`, and the error itself is logged, never sent.
#[derive(Debug)]
pub struct HostRefusal(Box<Refusal>);

#[derive(Debug)]
enum Refusal {
    Said {
        kind: HostRefusalKind,
        code: String,
        message: String,
        retry_after: Option<Duration>,
    },
    Fault(Box<dyn Error + Send + Sync>),
}

/// What a host's refusal is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostRefusalKind {
    /// What the client sent makes no sense to the host.
    Invalid,
    /// The caller may not do this.
    Forbidden,
    /// The state the host keeps does not allow it now.
    Conflict,
    /// The caller has done it too often, or used up what they had.
    TooManyRequests,
    /// The host failed to decide.
    Unavailable,
}

impl HostRefusal {
    /// What the client sent makes no sense: a context that names nothing. `422` over HTTP.
    pub fn invalid(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::said(HostRefusalKind::Invalid, code, message)
    }

    /// The caller may not do this. `403` over HTTP.
    pub fn forbidden(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::said(HostRefusalKind::Forbidden, code, message)
    }

    /// The state the host keeps does not allow it now: a closed conversation. `409` over HTTP.
    pub fn conflict(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::said(HostRefusalKind::Conflict, code, message)
    }

    /// The caller has done it too often, or used up what they had. `429` over HTTP.
    pub fn too_many_requests(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::said(HostRefusalKind::TooManyRequests, code, message)
    }

    /// The host failed to decide: `error`, or a text where it has none of its own. `503` over HTTP,
    /// as `host_unavailable`; the error is logged, never sent. A `?` on an error says the same.
    pub fn unavailable(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(Box::new(Refusal::Fault(error.into())))
    }

    /// Say when asking again may succeed (`Retry-After` over HTTP). A fault says nothing of it.
    pub fn with_retry_after(mut self, delay: Duration) -> Self {
        if let Refusal::Said { retry_after, .. } = &mut *self.0 {
            *retry_after = Some(delay);
        }
        self
    }

    fn said(kind: HostRefusalKind, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self(Box::new(Refusal::Said {
            kind,
            code: code.into(),
            message: message.into(),
            retry_after: None,
        }))
    }

    pub fn kind(&self) -> HostRefusalKind {
        match &*self.0 {
            Refusal::Said { kind, .. } => *kind,
            Refusal::Fault(_) => HostRefusalKind::Unavailable,
        }
    }

    /// The host's code; `host_unavailable` where the host failed to decide.
    pub fn code(&self) -> &str {
        match &*self.0 {
            Refusal::Said { code, .. } => code,
            Refusal::Fault(_) => "host_unavailable",
        }
    }

    /// The host's words; of a fault, only that there was one.
    pub fn message(&self) -> &str {
        match &*self.0 {
            Refusal::Said { message, .. } => message,
            Refusal::Fault(_) => "the host could not prepare this; try again later",
        }
    }

    /// When asking again may succeed, where the host said.
    pub fn retry_after(&self) -> Option<Duration> {
        match &*self.0 {
            Refusal::Said { retry_after, .. } => *retry_after,
            Refusal::Fault(_) => None,
        }
    }

    /// The error a hook failed with, for the log.
    pub(crate) fn fault(&self) -> Option<&(dyn Error + Send + Sync)> {
        match &*self.0 {
            Refusal::Said { .. } => None,
            Refusal::Fault(error) => Some(&**error),
        }
    }
}

/// What a caller may be told of it.
impl fmt::Display for HostRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl<E: Error + Send + Sync + 'static> From<E> for HostRefusal {
    fn from(error: E) -> Self {
        Self::unavailable(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_the_hosts_words_and_a_fault_says_nothing_of_itself() {
        let refusal = HostRefusal::too_many_requests("quota_spent", "今天的额度用完了")
            .with_retry_after(Duration::from_secs(60));
        assert_eq!(refusal.kind(), HostRefusalKind::TooManyRequests);
        assert_eq!(
            (refusal.code(), refusal.message()),
            ("quota_spent", "今天的额度用完了")
        );
        assert_eq!(refusal.retry_after(), Some(Duration::from_secs(60)));
        assert!(refusal.fault().is_none());

        let fault = HostRefusal::from(std::io::Error::other("db-7.internal refused"));
        assert_eq!(fault.kind(), HostRefusalKind::Unavailable);
        assert_eq!(fault.code(), "host_unavailable");
        assert!(!fault.to_string().contains("db-7"));
        assert!(fault.fault().unwrap().to_string().contains("db-7"));

        let told = HostRefusal::unavailable("the ledger has no row for this tenant");
        assert_eq!(told.kind(), HostRefusalKind::Unavailable);
        assert!(told.fault().unwrap().to_string().contains("no row"));
        assert_eq!(fault.with_retry_after(Duration::ZERO).retry_after(), None);
    }
}
