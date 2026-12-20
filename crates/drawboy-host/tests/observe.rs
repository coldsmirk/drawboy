//! A host sees each frame a turn sends, as it is sent: the same frames its client reads, and the
//! turn's end even once the client has gone.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use drawboy::mock::{ScriptedResponse, finish_chunk, sse, start_mock, text_chunk};
use drawboy::{Frame, ToolSet};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::{Assistant, ChatRequest, Host, MemoryTools, Principal, TurnContext};
use futures::StreamExt;
use tokio::sync::Notify;

/// Keeps each frame it is shown, with the session of the turn that sent it, and says when a turn
/// has finished.
#[derive(Default)]
struct ObservingHost {
    seen: Arc<Mutex<Vec<(String, Frame)>>>,
    finished: Arc<Notify>,
}

impl Host for ObservingHost {
    fn system_prompt(&self) -> &str {
        "You answer."
    }

    fn tools(&self, _turn: &TurnContext, _memory: &MemoryTools) -> ToolSet {
        ToolSet::new()
    }

    fn observe(&self, turn: &TurnContext, frame: &Frame) {
        self.seen
            .lock()
            .expect("the frames seen")
            .push((turn.session_id().to_owned(), frame.clone()));
        if matches!(frame, Frame::Finish { .. }) {
            self.finished.notify_one();
        }
    }
}

/// An assistant over `host` whose provider answers as scripted.
async fn assistant(host: ObservingHost, script: Vec<ScriptedResponse>) -> Assistant {
    let (_provider, config) = start_mock(script).await;
    Assistant::builder(host)
        .sessions(InMemorySessionStore::default())
        .providers(InMemoryProviderStore::default())
        .memories(InMemoryMemoryStore::default())
        .env_bootstrap(Some(config))
        .build()
}

fn hello() -> ChatRequest {
    ChatRequest {
        message: "hi".to_owned(),
        ..ChatRequest::default()
    }
}

#[tokio::test]
async fn a_host_sees_the_frames_its_client_reads_from_the_turns_start_to_its_finish() {
    let host = ObservingHost::default();
    let seen = host.seen.clone();
    let assistant = assistant(
        host,
        vec![sse(&[text_chunk("Hello."), finish_chunk("stop")])],
    )
    .await;

    let read: Vec<Frame> = assistant
        .start_turn(&Principal::new("alice"), hello())
        .await
        .expect("the turn starts")
        .collect()
        .await;

    let seen = seen.lock().expect("the frames seen").clone();
    let Some(Frame::TurnStart { session_id, .. }) = read.first() else {
        panic!("a turn starts with turn_start: {read:?}");
    };
    assert!(seen.iter().all(|(session, _)| session == session_id));
    let frames: Vec<Frame> = seen.into_iter().map(|(_, frame)| frame).collect();
    assert_eq!(frames, read);
}

#[tokio::test]
async fn a_host_sees_a_turn_finish_whose_client_has_gone() {
    let host = ObservingHost::default();
    let seen = host.seen.clone();
    let finished = host.finished.clone();
    let assistant = assistant(host, vec![ScriptedResponse::Hang]).await;
    let mut stream = assistant
        .start_turn(&Principal::new("alice"), hello())
        .await
        .expect("the turn starts");
    let first = stream.next().await;
    assert!(matches!(first, Some(Frame::TurnStart { .. })), "{first:?}");

    drop(stream);

    tokio::time::timeout(Duration::from_secs(30), finished.notified())
        .await
        .expect("the turn's finish is seen though nobody reads it");
    let last = seen.lock().expect("the frames seen").last().cloned();
    assert!(matches!(last, Some((_, Frame::Finish { .. }))), "{last:?}");
}
