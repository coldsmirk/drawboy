//! `reqwest::Client` as the host's [`HttpClient`], and the default client a host that names none
//! takes.

use std::time::Duration;

use bytes::Bytes;
use futures::future::BoxFuture;
use futures::{StreamExt, TryFutureExt};

use super::{HttpClient, HttpError, HttpErrorKind, ResponseBody, SharedHttpClient};

/// How long the default client waits for a connection. It sets no overall timeout: a streaming
/// reply may run for minutes, and the turn policy bounds silences instead.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

impl HttpClient for reqwest::Client {
    fn send(
        &self,
        request: http::Request<Bytes>,
    ) -> BoxFuture<'static, Result<http::Response<ResponseBody>, HttpError>> {
        let request = reqwest::Request::try_from(request.map(reqwest::Body::from));
        let client = self.clone();
        Box::pin(async move {
            let response = client
                .execute(request.map_err(classify)?)
                .map_err(classify)
                .await?;
            let status = response.status();
            let version = response.version();
            let headers = response.headers().clone();
            let body: ResponseBody = response
                .bytes_stream()
                .map(|chunk| chunk.map_err(classify))
                .boxed();
            let mut answer = http::Response::new(body);
            *answer.status_mut() = status;
            *answer.version_mut() = version;
            *answer.headers_mut() = headers;
            Ok(answer)
        })
    }
}

impl From<reqwest::Client> for SharedHttpClient {
    fn from(client: reqwest::Client) -> Self {
        Self::new(client)
    }
}

impl SharedHttpClient {
    /// A reqwest client that connects within ten seconds and sets no overall timeout.
    ///
    /// # Panics
    ///
    /// Where reqwest cannot build its client — no TLS backend, no trust roots: boot code, and a
    /// host that cannot reach any provider at all.
    pub fn reqwest() -> Self {
        reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .expect("the default HTTP client builds")
            .into()
    }
}

fn classify(error: reqwest::Error) -> HttpError {
    let kind = if error.is_timeout() {
        HttpErrorKind::Timeout
    } else {
        HttpErrorKind::Network
    };
    HttpError::new(kind, error)
}
