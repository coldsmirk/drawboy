//! The host's client under rig's wires: [`SharedHttpClient`] as rig's `HttpClientExt`, keeping
//! the contract rig's own transports keep — an error status is an error that carries the
//! status, the headers and the body; a success's body is read lazily, or streamed.

use std::future::Future;

use bytes::Bytes;
use futures::{StreamExt, TryFutureExt};
use rig::http_client::{
    Error, HttpClientExt, LazyBody, MultipartForm, Request, Response, Result, StreamingResponse,
};

use super::{ResponseBody, SharedHttpClient, read_body};

/// [`SharedHttpClient`] as rig sends through it.
#[derive(Clone)]
pub(crate) struct RigHttpClient(SharedHttpClient);

impl From<SharedHttpClient> for RigHttpClient {
    fn from(client: SharedHttpClient) -> Self {
        Self(client)
    }
}

/// No wire drawboy speaks sends a multipart body (rig's transcription and image uploads do).
#[derive(Debug, thiserror::Error)]
#[error("drawboy sends no multipart body through the host's client")]
struct MultipartUnsent;

impl RigHttpClient {
    /// Sends `request` and answers with its head and body, an error status refused.
    fn answer<T: Into<Bytes>>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = Result<http::Response<ResponseBody>>> + Send + 'static {
        let sent = self.0.send(request.map(Into::into));
        async move {
            let response = sent.await.map_err(Error::instance)?;
            if response.status().is_success() {
                return Ok(response);
            }
            let (head, body) = response.into_parts();
            let body = match read_body(body).await {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(error) => format!("failed to read error response body: {error}"),
            };
            Err(Error::non_success_with_details(
                head.status,
                head.headers,
                body,
            ))
        }
    }
}

impl HttpClientExt for RigHttpClient {
    fn send<T, U>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = Result<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes>,
        U: From<Bytes> + Send + 'static,
    {
        self.answer(request).map_ok(|response| {
            response.map(|body| -> LazyBody<U> {
                Box::pin(read_body(body).map_ok(U::from).map_err(Error::instance))
            })
        })
    }

    fn send_multipart<U>(
        &self,
        _request: Request<MultipartForm>,
    ) -> impl Future<Output = Result<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        std::future::ready(Err(Error::instance(MultipartUnsent)))
    }

    fn send_streaming<T>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = Result<StreamingResponse>> + Send
    where
        T: Into<Bytes> + Send,
    {
        self.answer(request).map_ok(|response| {
            response.map(|body| -> rig::http_client::BoxedStream {
                Box::pin(body.map(|chunk| chunk.map_err(Error::instance)))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use futures::future::BoxFuture;
    use futures::stream;
    use http::{HeaderValue, StatusCode};

    use super::*;
    use crate::http_client::{HttpClient, HttpError, HttpErrorKind};

    /// Answers every request with one status, header and body in two chunks.
    struct Answering(StatusCode);

    impl HttpClient for Answering {
        fn send(
            &self,
            _request: http::Request<Bytes>,
        ) -> BoxFuture<'static, std::result::Result<http::Response<ResponseBody>, HttpError>>
        {
            let body: ResponseBody = stream::iter([
                Ok(Bytes::from_static(b"{\"a\":")),
                Ok(Bytes::from_static(b"1}")),
            ])
            .boxed();
            let response = http::Response::builder()
                .status(self.0)
                .header("retry-after", "3")
                .body(body)
                .expect("the response builds");
            Box::pin(std::future::ready(Ok(response)))
        }
    }

    /// Fails every request as timed out.
    struct TimingOut;

    impl HttpClient for TimingOut {
        fn send(
            &self,
            _request: http::Request<Bytes>,
        ) -> BoxFuture<'static, std::result::Result<http::Response<ResponseBody>, HttpError>>
        {
            let error = HttpError::new(HttpErrorKind::Timeout, "deadline elapsed");
            Box::pin(std::future::ready(Err(error)))
        }
    }

    fn client(inner: impl HttpClient) -> RigHttpClient {
        RigHttpClient::from(SharedHttpClient::new(inner))
    }

    fn request() -> Request<Bytes> {
        Request::post("http://127.0.0.1/v1/chat/completions")
            .body(Bytes::new())
            .expect("the request builds")
    }

    #[tokio::test]
    async fn a_successful_body_is_read_whole_on_demand() {
        let response = client(Answering(StatusCode::OK))
            .send::<_, Bytes>(request())
            .await
            .expect("an answer");
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().await.expect("a body");
        assert_eq!(body, Bytes::from_static(b"{\"a\":1}"));
    }

    #[tokio::test]
    async fn a_success_streams_its_chunks_as_they_come() {
        let response = client(Answering(StatusCode::OK))
            .send_streaming(request())
            .await
            .expect("an answer");
        let chunks: Vec<Bytes> = response
            .into_body()
            .map(|chunk| chunk.expect("a chunk"))
            .collect()
            .await;
        assert_eq!(chunks.len(), 2);
    }

    #[tokio::test]
    async fn an_error_status_is_an_error_with_its_status_headers_and_body() {
        let Err(error) = client(Answering(StatusCode::TOO_MANY_REQUESTS))
            .send_streaming(request())
            .await
        else {
            panic!("an error status is an error");
        };
        assert_eq!(
            error.non_success_status(),
            Some(StatusCode::TOO_MANY_REQUESTS)
        );
        assert_eq!(error.non_success_body(), Some("{\"a\":1}"));
        assert_eq!(
            error
                .non_success_headers()
                .and_then(|headers| headers.get("retry-after")),
            Some(&HeaderValue::from_static("3"))
        );
    }

    #[tokio::test]
    async fn a_timeout_reaches_rig_as_the_client_error_it_is() {
        let Err(error) = client(TimingOut).send::<_, Bytes>(request()).await else {
            panic!("a timeout is an error");
        };
        let Error::Instance(inner) = error else {
            panic!("the client's error is carried whole: {error}");
        };
        assert!(
            inner
                .downcast_ref::<HttpError>()
                .is_some_and(HttpError::is_timeout)
        );
    }
}
