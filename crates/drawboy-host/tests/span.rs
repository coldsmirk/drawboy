//! A turn runs in the span it was started in, so what the host traces of it stands beneath the
//! host's own request.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use drawboy::Frame;
use drawboy::mock::{finish_chunk, sse, start_mock, text_chunk};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::{
    Assistant, ChatRequest, Host, HostRefusal, Models, Principal, TurnContext, TurnSetup,
};
use futures::StreamExt;
use tracing::Instrument as _;

/// Keeps the name of the span each frame was observed in.
#[derive(Default)]
struct SpanHost {
    spans: Arc<Mutex<Vec<Option<&'static str>>>>,
}

#[async_trait]
impl Host for SpanHost {
    async fn prepare(&self, _turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        Ok(TurnSetup::new("You answer."))
    }

    fn observe(&self, _turn: &TurnContext, _frame: &Frame) {
        let span = tracing::Span::current();
        self.spans
            .lock()
            .expect("the spans seen")
            .push(span.metadata().map(tracing::Metadata::name));
    }
}

#[tokio::test]
async fn a_turn_runs_in_the_span_it_was_started_in_though_its_frames_are_read_outside_it() {
    let _subscriber = tracing::subscriber::set_default(tracing_subscriber::registry());
    let host = SpanHost::default();
    let spans = host.spans.clone();
    let (_provider, config) =
        start_mock(vec![sse(&[text_chunk("Hello."), finish_chunk("stop")])]).await;
    let assistant = Assistant::builder(
        host,
        InMemorySessionStore::default(),
        Models::managed(InMemoryProviderStore::default()).seeded_by(config),
    )
    .memory(InMemoryMemoryStore::default())
    .build();
    let request = ChatRequest::new("hi");

    let stream = assistant
        .start_turn(&Principal::new("alice"), request)
        .instrument(tracing::info_span!("caller"))
        .await
        .expect("the turn starts");
    let read: Vec<Frame> = stream.collect().await;

    let spans = spans.lock().expect("the spans seen").clone();
    assert_eq!(spans.len(), read.len());
    assert!(
        spans.iter().all(|span| *span == Some("caller")),
        "{spans:?}"
    );
}
