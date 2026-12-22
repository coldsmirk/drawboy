//! How a host's answer decides a turn: it may wait, with the session held; a stop ends the wait;
//! and a turn it refuses, or fails over, was never one.

mod common;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use drawboy::mock::{MockProvider, ScriptedResponse, completion, start_mock};
use drawboy::{FinishReason, Frame, ModelConfig, ToolSet, ToolSetError};
use drawboy_host::in_memory::{InMemoryRelay, InMemorySessionStore};
use drawboy_host::{
    Assistant, CancelOutcome, ChatRequest, CompactError, CompactRequest, Host, HostRefusal,
    HostRefusalKind, LeaseConfig, SessionError, TurnContext, TurnRefusal, TurnSetup,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

use common::{SaveNote, alice, converse, finish_of, reply, say, say_in, session_of};

/// How the host answers when it is asked to prepare.
enum Answer {
    Ready,
    /// Ready once told so.
    After(Arc<Notify>),
    Refuse(HostRefusal),
    Panic,
    ToolsNamedAlike,
}

/// What the host was told of a turn.
#[derive(Clone, Debug, PartialEq)]
struct AskedTurn {
    begun_by_a_message: bool,
    client_context: Option<Value>,
}

/// Answers as scripted, then always `Ready`.
#[derive(Clone, Default)]
struct DecidingHost {
    answers: Arc<Mutex<VecDeque<Answer>>>,
    /// Told of each time it is asked.
    asked: Arc<Notify>,
    /// Each turn it was asked of.
    turns: Arc<Mutex<Vec<AskedTurn>>>,
    /// Set as an answer it was waiting for is given up.
    given_up: Arc<AtomicBool>,
}

/// Says that a wait ended before its answer came.
struct Wait<'a> {
    given_up: &'a AtomicBool,
    answered: bool,
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        self.given_up.store(!self.answered, Ordering::SeqCst);
    }
}

#[async_trait]
impl Host for DecidingHost {
    async fn prepare(&self, turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        self.turns.lock().unwrap().push(AskedTurn {
            begun_by_a_message: turn.message().is_some(),
            client_context: turn.client_context().cloned(),
        });
        self.asked.notify_one();
        let answer = self.answers.lock().unwrap().pop_front();
        let setup = TurnSetup::new("You take notes.");
        match answer.unwrap_or(Answer::Ready) {
            Answer::Ready => Ok(setup),
            Answer::After(told) => {
                let mut wait = Wait {
                    given_up: &self.given_up,
                    answered: false,
                };
                told.notified().await;
                wait.answered = true;
                Ok(setup)
            }
            Answer::Refuse(refusal) => Err(refusal),
            Answer::Panic => panic!("a host bug"),
            Answer::ToolsNamedAlike => Ok(setup.with_tools(
                ToolSet::new()
                    .tool(SaveNote(Arc::default()))
                    .tool(SaveNote(Arc::default())),
            )),
        }
    }
}

/// A deployment of the host, and the provider its turns would call.
struct Bench {
    host: DecidingHost,
    sessions: InMemorySessionStore,
    relay: InMemoryRelay,
    provider: MockProvider,
    config: ModelConfig,
}

impl Bench {
    async fn start(answers: Vec<Answer>, responses: Vec<ScriptedResponse>) -> Self {
        let (provider, config) = start_mock(responses).await;
        let host = DecidingHost::default();
        host.answers.lock().unwrap().extend(answers);
        Self {
            host,
            sessions: InMemorySessionStore::new(),
            relay: InMemoryRelay::new(),
            provider,
            config,
        }
    }

    /// An assistant of the deployment, whose leases lapse soon unless they are renewed.
    fn replica(&self) -> Assistant {
        Assistant::builder(
            self.host.clone(),
            self.sessions.clone(),
            self.config.clone(),
        )
        .relay(self.relay.clone())
        .lease(LeaseConfig {
            duration: Duration::from_millis(400),
            renew_every: Duration::from_millis(50),
        })
        .build()
    }

    /// Start `request` on `assistant` in a task, and wait until the host is asked about it.
    async fn asking(
        &self,
        assistant: &Assistant,
        request: ChatRequest,
    ) -> tokio::task::JoinHandle<Result<Vec<Frame>, TurnRefusal>> {
        let assistant = assistant.clone();
        let turn = tokio::spawn(async move {
            let stream = assistant.start_turn(&alice(), request).await?;
            Ok(common::drain(stream).await)
        });
        self.host.asked.notified().await;
        turn
    }
}

/// `say`, as the first message of the session `s1`.
fn first(text: &str) -> ChatRequest {
    let mut request = say_in("s1", text);
    request.message_id = Some("m1".to_owned());
    request
}

/// Nothing is left of the session `s1`, which a turn that never was would have begun.
async fn assert_never_began(assistant: &Assistant) {
    let gone = async {
        while !matches!(
            assistant.session(&alice(), "s1", 0).await,
            Err(SessionError::NotFound)
        ) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), gone)
        .await
        .expect("no conversation is left");
    assert!(
        assistant
            .sessions(&alice(), None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_refused_first_message_leaves_no_conversation() {
    let refusal = HostRefusal::too_many_requests("quota_spent", "Today's quota is used up.")
        .with_retry_after(Duration::from_secs(60));
    let bench = Bench::start(vec![Answer::Refuse(refusal)], vec![reply("Noted.")]).await;
    let assistant = bench.replica();

    let refused = assistant.start_turn(&alice(), first("hello")).await;
    let Err(TurnRefusal::Host(refusal)) = refused else {
        panic!("the host refused it");
    };
    assert_eq!(refusal.kind(), HostRefusalKind::TooManyRequests);
    assert_eq!(refusal.code(), "quota_spent");
    assert_never_began(&assistant).await;
    assert_eq!(bench.provider.calls(), 0, "nothing was sent");

    // Asked again under the same ids, the turn runs.
    let frames = converse(&assistant, first("hello")).await;
    assert_eq!(finish_of(&frames), FinishReason::Stop);
    assert_eq!(session_of(&frames), "s1");
}

#[tokio::test]
async fn a_refused_turn_leaves_its_conversation_as_it_was() {
    let refusal = HostRefusal::conflict("closed", "This conversation is closed.");
    let bench = Bench::start(
        vec![Answer::Ready, Answer::Refuse(refusal)],
        vec![reply("One."), reply("Two.")],
    )
    .await;
    let assistant = bench.replica();
    converse(&assistant, first("hello")).await;
    let before = assistant.session(&alice(), "s1", 0).await.unwrap();

    assert!(matches!(
        assistant.start_turn(&alice(), say_in("s1", "again")).await,
        Err(TurnRefusal::Host(_))
    ));
    let after = assistant.session(&alice(), "s1", 0).await.unwrap();
    assert_eq!(
        (after.length, after.turn_active, &after.last_message_id),
        (before.length, false, &before.last_message_id)
    );
    let frames = converse(&assistant, say_in("s1", "and again")).await;
    assert_eq!(finish_of(&frames), FinishReason::Stop);
}

#[tokio::test]
async fn a_host_that_fails_or_panics_leaves_nothing_behind() {
    let fault = HostRefusal::from(std::io::Error::other("db-7.internal refused"));
    let bench = Bench::start(vec![Answer::Refuse(fault), Answer::Panic], Vec::new()).await;
    let assistant = bench.replica();

    let failed = assistant.start_turn(&alice(), first("hello")).await;
    let Err(TurnRefusal::Host(refusal)) = failed else {
        panic!("the host failed");
    };
    assert_eq!(refusal.kind(), HostRefusalKind::Unavailable);
    assert!(!refusal.to_string().contains("db-7"), "{refusal}");
    assert_never_began(&assistant).await;

    assert!(matches!(
        assistant.start_turn(&alice(), first("hello")).await,
        Err(TurnRefusal::Internal)
    ));
    assert_never_began(&assistant).await;
    assert_eq!(bench.provider.calls(), 0, "nothing was sent");
}

#[tokio::test]
async fn tools_that_cannot_serve_a_turn_refuse_it() {
    let bench = Bench::start(vec![Answer::ToolsNamedAlike], Vec::new()).await;
    let assistant = bench.replica();
    let refused = assistant.start_turn(&alice(), first("hello")).await;
    let Err(TurnRefusal::InvalidTools(fault)) = refused else {
        panic!("two tools of one name");
    };
    assert_eq!(fault, ToolSetError::DuplicateTool("save_note".to_owned()));
    assert_never_began(&assistant).await;
}

#[tokio::test]
async fn a_host_may_take_longer_than_a_lease_lasts() {
    let told = Arc::new(Notify::new());
    let bench = Bench::start(
        vec![Answer::After(told.clone())],
        vec![reply("Noted, at last.")],
    )
    .await;
    let (assistant, other) = (bench.replica(), bench.replica());
    let turn = bench.asking(&assistant, first("hello")).await;
    // Well past the lease's own duration, the session is still this turn's.
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert!(matches!(
        other.start_turn(&alice(), say_in("s1", "anyone?")).await,
        Err(TurnRefusal::Busy)
    ));
    told.notify_one();
    let frames = turn.await.unwrap().expect("the turn starts");
    assert_eq!(finish_of(&frames), FinishReason::Stop);
    let view = assistant.session(&alice(), "s1", 0).await.unwrap();
    assert_eq!((view.length, view.turn_active), (2, false));
}

#[tokio::test]
async fn a_stop_ends_the_wait_on_whichever_replica_it_lands() {
    for lands_elsewhere in [false, true] {
        let bench = Bench::start(vec![Answer::After(Arc::default())], Vec::new()).await;
        let (assistant, other) = (bench.replica(), bench.replica());
        let turn = bench.asking(&assistant, first("hello")).await;
        let stopped_on = if lands_elsewhere { &other } else { &assistant };
        assert_eq!(
            stopped_on.cancel(&alice(), "s1", "m1").await.unwrap(),
            CancelOutcome::Requested
        );
        let refused = tokio::time::timeout(Duration::from_secs(5), turn)
            .await
            .expect("the stop ends the wait")
            .unwrap();
        assert!(matches!(refused, Err(TurnRefusal::Cancelled)));
        assert!(
            bench.host.given_up.load(Ordering::SeqCst),
            "the host's future is dropped"
        );
        assert_never_began(&assistant).await;
    }
}

#[tokio::test]
async fn a_shutdown_ends_the_wait() {
    let bench = Bench::start(vec![Answer::After(Arc::default())], Vec::new()).await;
    let assistant = bench.replica();
    let turn = bench.asking(&assistant, first("hello")).await;
    assert!(assistant.shutdown(Duration::from_secs(5)).await);
    assert!(matches!(
        turn.await.unwrap(),
        Err(TurnRefusal::ShuttingDown)
    ));
    assert_never_began(&assistant).await;
}

#[tokio::test]
async fn a_client_that_leaves_ends_the_wait() {
    let bench = Bench::start(vec![Answer::After(Arc::default())], Vec::new()).await;
    let assistant = bench.replica();
    let turn = bench.asking(&assistant, first("hello")).await;
    turn.abort();
    assert_never_began(&assistant).await;
    assert!(bench.host.given_up.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_compaction_is_asked_of_the_host_as_a_turn_is() {
    let long = "x".repeat(20_000);
    let mut responses: Vec<ScriptedResponse> = (0..4).map(|_| reply(&long)).collect();
    responses.push(completion("They wrote four long notes."));
    let bench = Bench::start(Vec::new(), responses).await;
    let assistant = bench.replica();
    for _ in 0..4 {
        converse(&assistant, say_in("s1", &long)).await;
    }

    let refusal = HostRefusal::forbidden("read_only", "You may only read here.");
    let answers = [Answer::Refuse(refusal), Answer::Panic];
    bench.host.answers.lock().unwrap().extend(answers);
    let compact = || async {
        let mut request = CompactRequest::new("s1");
        request.context = Some(json!({ "page": "notes" }));
        assistant.compact(&alice(), request).await
    };
    assert!(matches!(
        compact().await,
        Err(CompactError::Host(refusal)) if refusal.code() == "read_only"
    ));
    assert!(matches!(compact().await, Err(CompactError::Internal)));
    assert_eq!(bench.provider.calls(), 4, "nothing was sent");

    let compaction = compact().await.expect("the session was given back");
    assert!(compaction.compacted);
    let asked = bench.host.turns.lock().unwrap().split_off(4);
    assert_eq!(
        asked,
        vec![
            AskedTurn {
                begun_by_a_message: false,
                client_context: Some(json!({ "page": "notes" })),
            };
            3
        ],
        "no message begins a compaction, and its client's context is told"
    );
}

#[tokio::test]
async fn an_assistant_has_what_it_was_built_with_and_no_more() {
    let bench = Bench::start(Vec::new(), vec![reply("Hello.")]).await;
    let assistant = bench.replica();
    assert!(
        assistant.providers().is_none(),
        "its model is named in code"
    );
    assert!(assistant.memory().is_none(), "it keeps no memory");
    let status = assistant.status().await.unwrap();
    assert!(status.enabled);
    assert_eq!(status.models.len(), 1);
    assert_eq!(
        status.default_model.as_deref(),
        Some("deepseek/deepseek-v4-pro")
    );
    let frames = converse(&assistant, say("hi")).await;
    assert_eq!(finish_of(&frames), FinishReason::Stop);

    let off = Assistant::builder(
        DecidingHost::default(),
        InMemorySessionStore::new(),
        None::<ModelConfig>,
    )
    .build();
    assert!(!off.status().await.unwrap().enabled);
    assert!(matches!(
        off.start_turn(&alice(), say("hi")).await,
        Err(TurnRefusal::NotConfigured)
    ));
}
