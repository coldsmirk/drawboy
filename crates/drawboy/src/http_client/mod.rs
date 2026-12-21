//! The host's HTTP client: the one seam every provider call drawboy makes rides — a round's
//! streaming completion, a model listing, a probe, the catalog's refresh.
//!
//! drawboy names no HTTP library of its own. A host hands it a [`SharedHttpClient`] over its own
//! client — its connection pool, its TLS stack and trust roots, its proxy policy — so a binary
//! that links drawboy carries one HTTP client, not a second beside its own. The `reqwest`
//! feature (on by default) implements [`HttpClient`] for `reqwest::Client` and gives the
//! default client a host that names none takes.
//!
//! The seam speaks the `http` crate's types: a request with its whole body, an answer whose body
//! arrives as a stream of chunks. A failure is said as an [`HttpError`] of a closed
//! [`HttpErrorKind`], which is all drawboy reads of it.

#[cfg(feature = "reqwest")]
mod reqwest;
pub(crate) mod rig;

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use futures::TryStreamExt;
use futures::future::BoxFuture;
use futures::stream::BoxStream;

/// A response's body as it arrives, chunk by chunk.
pub type ResponseBody = BoxStream<'static, Result<Bytes, HttpError>>;

/// An HTTP client a host implements: sends one request and answers with its response once the
/// head has arrived, the body streaming behind it.
///
/// Any status is an answer: a client never turns an error status into an [`HttpError`], which
/// is kept for a request that got no answer, or whose body broke off.
pub trait HttpClient: Send + Sync + 'static {
    fn send(
        &self,
        request: http::Request<Bytes>,
    ) -> BoxFuture<'static, Result<http::Response<ResponseBody>, HttpError>>;
}

/// The host's [`HttpClient`] as drawboy holds it: cheap to clone, one client behind every clone.
#[derive(Clone)]
pub struct SharedHttpClient(Arc<dyn HttpClient>);

impl SharedHttpClient {
    pub fn new(client: impl HttpClient) -> Self {
        Self(Arc::new(client))
    }

    /// Sends `request`, answering once the response's head has arrived.
    pub fn send(
        &self,
        request: http::Request<Bytes>,
    ) -> BoxFuture<'static, Result<http::Response<ResponseBody>, HttpError>> {
        self.0.send(request)
    }
}

impl fmt::Debug for SharedHttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedHttpClient").finish_non_exhaustive()
    }
}

/// Why a request got no answer, or its body broke off.
#[derive(Debug)]
pub struct HttpError {
    kind: HttpErrorKind,
    source: Box<dyn Error + Send + Sync>,
}

/// What drawboy reads of an [`HttpError`]: whether the client gave up waiting, or the exchange
/// failed otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpErrorKind {
    /// The client's own time ran out (connecting, or waiting on the answer).
    Timeout,
    /// The request could not be sent, or its answer could not be read: connection refused, a
    /// name not resolved, a certificate not trusted, a connection reset.
    Network,
}

impl HttpError {
    pub fn new(kind: HttpErrorKind, source: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self {
            kind,
            source: source.into(),
        }
    }

    pub fn kind(&self) -> HttpErrorKind {
        self.kind
    }

    pub fn is_timeout(&self) -> bool {
        self.kind == HttpErrorKind::Timeout
    }
}

/// The client's own error, said and chained as it says itself: the kind is what drawboy reads,
/// never words of its own.
impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.source, f)
    }
}

impl Error for HttpError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.source()
    }
}

/// Reads `body` whole.
pub(crate) async fn read_body(body: ResponseBody) -> Result<Bytes, HttpError> {
    let chunks: Vec<Bytes> = body.try_collect().await?;
    Ok(Bytes::from(chunks.concat()))
}
