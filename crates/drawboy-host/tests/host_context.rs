//! What a host establishes about a request beside its principal: it reaches the turn's hooks, and
//! it chooses the words the request is answered in.

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use drawboy::mock::{ScriptedResponse, start_mock};
use drawboy::{AssistantPart, FailureClass, Frame, Lexicon, ToolSet, UiMessage};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::{
    Assistant, ChatRequest, Host, HostContext, MemoryTools, Principal, TurnContext,
};
use futures::StreamExt;
use serde_json::json;

/// The language a request is answered in, as a host's middleware establishes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Language {
    English,
    Chinese,
}

/// Speaks each request's language, and records what each turn's hooks were handed.
struct SpeakingHost {
    seen: Arc<Mutex<Vec<Option<Language>>>>,
}

impl Host for SpeakingHost {
    fn system_prompt(&self) -> &str {
        "You answer."
    }

    fn tools(&self, turn: &TurnContext, _memory: &MemoryTools) -> ToolSet {
        self.seen
            .lock()
            .expect("the record of hooks")
            .push(turn.host_context().get::<Language>().copied());
        ToolSet::new()
    }

    fn lexicon(&self, context: &HostContext) -> Lexicon {
        match context.get::<Language>() {
            Some(Language::Chinese) => Lexicon::zh_cn(),
            Some(Language::English) | None => Lexicon::default(),
        }
    }
}

fn refused_by_the_provider() -> ScriptedResponse {
    ScriptedResponse::error(
        StatusCode::BAD_REQUEST,
        json!({ "error": { "message": "malformed" } }),
    )
}

/// The `error` part a failed turn's reply ends with.
fn failure_message(messages: &[UiMessage]) -> Option<String> {
    messages.iter().find_map(|message| match message {
        UiMessage::Assistant { parts } => parts.iter().find_map(|part| match part {
            AssistantPart::Error { message, .. } => Some(message.clone()),
            _ => None,
        }),
        _ => None,
    })
}

#[tokio::test]
async fn a_request_is_answered_in_the_words_its_host_chose_for_it() {
    let (_provider, config) = start_mock(vec![refused_by_the_provider()]).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let assistant = Assistant::builder(SpeakingHost { seen: seen.clone() })
        .sessions(InMemorySessionStore::default())
        .providers(InMemoryProviderStore::default())
        .memories(InMemoryMemoryStore::default())
        .env_bootstrap(Some(config))
        .build();
    let principal = Principal::new("alice");

    let frames: Vec<Frame> = assistant
        .start_turn(
            &principal,
            ChatRequest {
                message: "hi".to_owned(),
                host_context: HostContext::new(Language::Chinese),
                ..ChatRequest::default()
            },
        )
        .await
        .expect("the turn starts")
        .collect()
        .await;

    let refused = Lexicon::zh_cn()
        .failure_message(FailureClass::InvalidRequest)
        .to_owned();
    assert!(
        frames
            .iter()
            .any(|frame| matches!(frame, Frame::Error { message, .. } if *message == refused)),
        "the stream speaks the request's words: {frames:?}"
    );
    assert_eq!(
        *seen.lock().expect("the record of hooks"),
        vec![Some(Language::Chinese)],
        "the turn's hooks were handed what the host established"
    );

    let session_id = frames
        .iter()
        .find_map(|frame| match frame {
            Frame::TurnStart { session_id, .. } => Some(session_id.clone()),
            _ => None,
        })
        .expect("the turn names its session");
    for (language, lexicon) in [
        (Language::English, Lexicon::default()),
        (Language::Chinese, Lexicon::zh_cn()),
    ] {
        let view = assistant
            .session(&principal, &HostContext::new(language), &session_id, 0)
            .await
            .expect("the session reads back");
        assert_eq!(
            failure_message(&view.messages).as_deref(),
            Some(lexicon.failure_message(FailureClass::InvalidRequest)),
            "a read speaks its own request's words, whatever the turn spoke"
        );
    }
}

#[test]
fn a_host_context_answers_only_the_type_it_holds() {
    let context = HostContext::new(Language::English);
    assert_eq!(context.get::<Language>(), Some(&Language::English));
    assert_eq!(context.get::<String>(), None);
    assert_eq!(HostContext::default().get::<Language>(), None);
    assert_eq!(format!("{context:?}"), "HostContext(..)");
}
