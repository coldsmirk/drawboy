//! The runtime end to end: turns over a real HTTP mock provider, on the in-memory stores — two
//! assistants sharing them play two replicas of one deployment.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use drawboy::mock::{
    ScriptedResponse, completion, finish_chunk_with_usage, sse, start_mock, text_chunk,
    tool_call_parts,
};
use drawboy::{
    AbortReason, AssistantConfig, FinishReason, Frame, InteractionAnswer, MemoryKind, MemoryScope,
    ModelSettings, ProviderKind, RequestPurpose, StoredEntry, Tool, ToolContext, ToolEffect,
    ToolSet, UiMessage, Verdict,
};
use drawboy_host::in_memory::{
    InMemoryMemoryStore, InMemoryProviderStore, InMemoryRelay, InMemorySessionStore, InMemoryUsage,
};
use drawboy_host::store::{
    ClaimOutcome, ClaimRequest, CompleteOutcome, Lease, LeaseStatus, Published, Relay,
    RelayedAnswer, SessionStore, StoreError, TurnCommit,
};
use drawboy_host::{
    AnswerError, AnswerOutcome, Assistant, CancelOutcome, ChatRequest, CompactError, DeleteOutcome,
    Host, HostContext, LeaseConfig, MemoryDraft, MemoryTools, OfferDraft, Principal, ProviderDraft,
    ProviderError, RelaySink, SessionError, TurnContext, TurnRefusal, TurnStream,
};
use futures::StreamExt;
use serde_json::{Value, json};
use uuid::Uuid;

/// `save_note`: counts its runs.
struct SaveNote(Arc<AtomicUsize>);

#[async_trait]
impl Tool for SaveNote {
    fn name(&self) -> &str {
        "save_note"
    }

    fn description(&self) -> &str {
        "Save a note."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "id": { "type": "integer" }, "title": { "type": "string" } } })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Value {
        self.0.fetch_add(1, Ordering::SeqCst);
        json!({ "saved": true, "title": input["title"] })
    }
}

struct NotesHost {
    saves: Arc<AtomicUsize>,
    panics: bool,
}

impl Host for NotesHost {
    fn system_prompt(&self) -> &str {
        "You take notes."
    }

    fn tools(&self, _turn: &TurnContext, memory: &MemoryTools) -> ToolSet {
        assert!(!self.panics, "a host bug");
        ToolSet::new()
            .tool_requiring_approval(SaveNote(self.saves.clone()))
            .tool(memory.remember())
    }
}

/// One deployment's shared state; each [`Deployment::replica`] is an assistant on it.
#[derive(Clone, Default)]
struct Deployment {
    sessions: InMemorySessionStore,
    providers: InMemoryProviderStore,
    memories: InMemoryMemoryStore,
    relay: InMemoryRelay,
    usage: InMemoryUsage,
    saves: Arc<AtomicUsize>,
}

impl Deployment {
    fn replica(&self, config: &AssistantConfig) -> Assistant {
        self.replica_with(config, LeaseConfig::default())
    }

    fn replica_with(&self, config: &AssistantConfig, lease: LeaseConfig) -> Assistant {
        Assistant::builder(NotesHost {
            saves: self.saves.clone(),
            panics: false,
        })
        .sessions(self.sessions.clone())
        .providers(self.providers.clone())
        .memories(self.memories.clone())
        .relay(self.relay.clone())
        .usage(self.usage.clone())
        .lease(lease)
        .env_bootstrap(Some(config.clone()))
        .build()
    }

    fn saves(&self) -> usize {
        self.saves.load(Ordering::SeqCst)
    }
}

fn alice() -> Principal {
    Principal::new("alice")
}

fn say(text: &str) -> ChatRequest {
    ChatRequest {
        message: text.to_owned(),
        ..ChatRequest::default()
    }
}

fn say_in(session_id: &str, text: &str) -> ChatRequest {
    ChatRequest {
        session_id: Some(session_id.to_owned()),
        ..say(text)
    }
}

fn reply(text: &str) -> ScriptedResponse {
    sse(&[text_chunk(text), finish_chunk_with_usage("stop", 100, 5)])
}

fn save_call() -> ScriptedResponse {
    sse(&[
        tool_call_parts(
            0,
            Some("c1"),
            Some("save_note"),
            r#"{"id":7,"title":"Hello"}"#,
        ),
        finish_chunk_with_usage("tool_calls", 100, 5),
    ])
}

async fn drain(mut stream: TurnStream) -> Vec<Frame> {
    let mut frames = Vec::new();
    while let Some(frame) = stream.next().await {
        frames.push(frame);
    }
    frames
}

async fn converse(assistant: &Assistant, request: ChatRequest) -> Vec<Frame> {
    drain(
        assistant
            .start_turn(&alice(), request)
            .await
            .expect("the turn starts"),
    )
    .await
}

fn session_of(frames: &[Frame]) -> String {
    match frames.first() {
        Some(Frame::TurnStart { session_id, .. }) => session_id.clone(),
        other => panic!("a turn opens with turn_start, got {other:?}"),
    }
}

fn message_of(frames: &[Frame]) -> String {
    match frames.first() {
        Some(Frame::TurnStart { message_id, .. }) => message_id.clone(),
        other => panic!("a turn opens with turn_start, got {other:?}"),
    }
}

fn finish_of(frames: &[Frame]) -> FinishReason {
    match frames.last() {
        Some(Frame::Finish { reason }) => *reason,
        other => panic!("a turn closes with finish, got {other:?}"),
    }
}

/// A turn parked on its approval card: the card's id, and the rest of its frames once it ends.
struct Parked {
    session_id: String,
    message_id: String,
    card: String,
    rest: tokio::task::JoinHandle<Vec<Frame>>,
}

async fn until_card(assistant: &Assistant, request: ChatRequest) -> Parked {
    let mut stream = assistant
        .start_turn(&alice(), request)
        .await
        .expect("the turn starts");
    let mut frames = Vec::new();
    loop {
        let frame = stream.next().await.expect("the turn parks on a card");
        let card = match &frame {
            Frame::InteractionRequest { id, .. } => Some(id.clone()),
            _ => None,
        };
        frames.push(frame);
        if let Some(card) = card {
            let session_id = session_of(&frames);
            let message_id = message_of(&frames);
            let rest = tokio::spawn(async move {
                while let Some(frame) = stream.next().await {
                    frames.push(frame);
                }
                frames
            });
            return Parked {
                session_id,
                message_id,
                card,
                rest,
            };
        }
    }
}

fn approve() -> InteractionAnswer {
    InteractionAnswer::Approval(Verdict::Approved)
}

#[tokio::test]
async fn a_turn_streams_commits_and_reads_back() {
    let (_provider, config) = start_mock(vec![reply("Noted.")]).await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    let frames = converse(&assistant, say("Remember the milk")).await;
    assert!(matches!(
        frames.first(),
        Some(Frame::TurnStart { position: 0, .. })
    ));
    assert_eq!(finish_of(&frames), FinishReason::Stop);
    let session_id = session_of(&frames);

    let view = assistant
        .session(&alice(), &HostContext::default(), &session_id, 0)
        .await
        .unwrap();
    assert_eq!(view.title, "Remember the milk");
    assert_eq!(view.length, 2);
    assert!(!view.turn_active);
    assert!(view.last_message_id.is_some());
    assert!(matches!(
        view.messages.as_slice(),
        [UiMessage::User { .. }, UiMessage::Assistant { .. }]
    ));
    let sessions = assistant.sessions(&alice(), None, 10).await.unwrap();
    assert_eq!(sessions.len(), 1);
    // Usage lands after the commit, priced from the model's data.
    let usage = deployment.usage.records();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].purpose, RequestPurpose::Round);
    assert_eq!(usage[0].owner, alice());
    assert!(usage[0].cost_usd.is_some());
}

#[tokio::test]
async fn a_later_turn_reads_back_from_its_position() {
    let (_provider, config) = start_mock(vec![reply("One."), reply("Two.")]).await;
    let assistant = Deployment::default().replica(&config);
    let first = converse(&assistant, say("first")).await;
    let session_id = session_of(&first);
    let second = converse(&assistant, say_in(&session_id, "second")).await;
    assert!(matches!(
        second.first(),
        Some(Frame::TurnStart { position: 2, .. })
    ));
    let turn = assistant
        .session(&alice(), &HostContext::default(), &session_id, 2)
        .await
        .unwrap();
    assert_eq!(turn.since, 2);
    assert_eq!(turn.messages.len(), 2);
    assert!(matches!(
        assistant
            .session(&alice(), &HostContext::default(), &session_id, 1)
            .await,
        Err(SessionError::NotATurnBoundary)
    ));
}

#[tokio::test]
async fn a_client_minted_session_id_is_honored_and_reconcilable() {
    let (_provider, config) = start_mock(vec![reply("Hi.")]).await;
    let assistant = Deployment::default().replica(&config);
    let request = ChatRequest {
        session_id: Some("client-session-1".to_owned()),
        message_id: Some("client-message-1".to_owned()),
        ..say("hello")
    };
    let frames = converse(&assistant, request).await;
    assert_eq!(session_of(&frames), "client-session-1");
    let view = assistant
        .session(&alice(), &HostContext::default(), "client-session-1", 0)
        .await
        .unwrap();
    assert_eq!(view.last_message_id.as_deref(), Some("client-message-1"));
}

#[tokio::test]
async fn sessions_are_private_to_their_owner() {
    let (_provider, config) = start_mock(vec![reply("Mine.")]).await;
    let assistant = Deployment::default().replica(&config);
    let session_id = session_of(&converse(&assistant, say("secret")).await);
    let bob = Principal::new("bob");
    assert!(matches!(
        assistant
            .session(&bob, &HostContext::default(), &session_id, 0)
            .await,
        Err(SessionError::NotFound)
    ));
    assert!(matches!(
        assistant
            .start_turn(&bob, say_in(&session_id, "let me in"))
            .await,
        Err(TurnRefusal::NotFound)
    ));
    assert_eq!(
        assistant.delete_session(&bob, &session_id).await.unwrap(),
        DeleteOutcome::NotFound
    );
    assert_eq!(
        assistant
            .cancel(&bob, &session_id, "any-message")
            .await
            .unwrap(),
        CancelOutcome::NotFound
    );
    assert!(assistant.sessions(&bob, None, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_approval_answered_through_the_assistant_runs_the_tool() {
    let (_provider, config) = start_mock(vec![save_call(), reply("Saved.")]).await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    let parked = until_card(&assistant, say("save it")).await;
    // While the card waits, the session is busy.
    assert!(matches!(
        assistant
            .start_turn(&alice(), say_in(&parked.session_id, "again"))
            .await,
        Err(TurnRefusal::Busy)
    ));
    assert_eq!(
        assistant
            .delete_session(&alice(), &parked.session_id)
            .await
            .unwrap(),
        DeleteOutcome::Busy
    );
    let outcome = assistant
        .answer(&alice(), &parked.session_id, &parked.card, approve())
        .await
        .unwrap();
    assert_eq!(outcome, AnswerOutcome::Delivered);
    let frames = parked.rest.await.unwrap();
    assert_eq!(finish_of(&frames), FinishReason::Stop);
    assert_eq!(deployment.saves(), 1);
}

#[tokio::test]
async fn an_answer_landing_on_another_replica_is_relayed_to_the_card() {
    let (_provider, config) = start_mock(vec![save_call(), reply("Saved.")]).await;
    let deployment = Deployment::default();
    let running = deployment.replica(&config);
    let other = deployment.replica(&config);
    let parked = until_card(&running, say("save it")).await;
    let outcome = other
        .answer(&alice(), &parked.session_id, &parked.card, approve())
        .await
        .unwrap();
    assert_eq!(outcome, AnswerOutcome::Relayed);
    let frames = parked.rest.await.unwrap();
    assert_eq!(finish_of(&frames), FinishReason::Stop);
    assert_eq!(deployment.saves(), 1);
}

#[tokio::test]
async fn every_replica_checks_an_answer_against_the_journaled_card() {
    let (_provider, config) = start_mock(vec![save_call(), reply("Saved.")]).await;
    let deployment = Deployment::default();
    let running = deployment.replica(&config);
    let other = deployment.replica(&config);
    let parked = until_card(&running, say("save it")).await;
    // The same verdicts wherever the answer lands — the replica holding the card or not.
    for replica in [&running, &other] {
        assert!(matches!(
            replica
                .answer(
                    &alice(),
                    &parked.session_id,
                    &parked.card,
                    InteractionAnswer::Question { answers: vec![] }
                )
                .await,
            Err(AnswerError::KindMismatch)
        ));
        assert!(matches!(
            replica
                .answer(&alice(), &parked.session_id, "no-such-card", approve())
                .await,
            Err(AnswerError::Stale)
        ));
    }
    // The card still waits, and takes its answer.
    let outcome = other
        .answer(&alice(), &parked.session_id, &parked.card, approve())
        .await
        .unwrap();
    assert_eq!(outcome, AnswerOutcome::Relayed);
    let frames = parked.rest.await.unwrap();
    assert_eq!(finish_of(&frames), FinishReason::Stop);
    assert_eq!(deployment.saves(), 1);
    // Answered, the card is stale everywhere.
    for replica in [&running, &other] {
        assert!(matches!(
            replica
                .answer(&alice(), &parked.session_id, &parked.card, approve())
                .await,
            Err(AnswerError::Stale)
        ));
    }
}

/// A relay whose first collection after an answer was published fails, as a store hiccup
/// would.
#[derive(Clone, Default)]
struct HiccupRelay {
    inner: InMemoryRelay,
    armed: Arc<std::sync::atomic::AtomicBool>,
    failed: Arc<AtomicUsize>,
}

#[async_trait]
impl Relay for HiccupRelay {
    async fn publish_answer(&self, answer: &RelayedAnswer) -> Result<Published, StoreError> {
        self.armed.store(true, Ordering::SeqCst);
        self.inner.publish_answer(answer).await
    }

    async fn take_answers(
        &self,
        interaction_ids: &[String],
    ) -> Result<Vec<RelayedAnswer>, StoreError> {
        if self.armed.swap(false, Ordering::SeqCst) {
            self.failed.fetch_add(1, Ordering::SeqCst);
            return Err(StoreError::Transient("the pool timed out".to_owned()));
        }
        self.inner.take_answers(interaction_ids).await
    }

    async fn publish_cancel(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<Published, StoreError> {
        self.inner.publish_cancel(session_id, message_id).await
    }

    fn listen(&self, sink: RelaySink) {
        self.inner.listen(sink);
    }
}

#[tokio::test]
async fn an_answer_whose_collection_failed_is_collected_on_the_next_pass() {
    let (_provider, config) = start_mock(vec![save_call(), reply("Saved.")]).await;
    let deployment = Deployment::default();
    let relay = HiccupRelay::default();
    let lease = LeaseConfig {
        duration: Duration::from_secs(5),
        renew_every: Duration::from_millis(100),
    };
    let build = || {
        Assistant::builder(NotesHost {
            saves: deployment.saves.clone(),
            panics: false,
        })
        .sessions(deployment.sessions.clone())
        .providers(deployment.providers.clone())
        .memories(deployment.memories.clone())
        .relay(relay.clone())
        .lease(lease)
        .env_bootstrap(Some(config.clone()))
        .build()
    };
    let running = build();
    let other = build();
    let parked = until_card(&running, say("save it")).await;
    let outcome = other
        .answer(&alice(), &parked.session_id, &parked.card, approve())
        .await
        .unwrap();
    assert_eq!(outcome, AnswerOutcome::Relayed);
    // The signal's collection fails; the next pass — no further signal needed — delivers it.
    let frames = tokio::time::timeout(Duration::from_secs(5), parked.rest)
        .await
        .expect("a later pass collects the answer")
        .unwrap();
    assert_eq!(finish_of(&frames), FinishReason::Stop);
    assert_eq!(deployment.saves(), 1);
    assert_eq!(relay.failed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_cancel_on_another_replica_stops_the_turn() {
    let (_provider, config) = start_mock(vec![save_call()]).await;
    let deployment = Deployment::default();
    let running = deployment.replica(&config);
    let other = deployment.replica(&config);
    let parked = until_card(&running, say("save it")).await;
    assert_eq!(
        other
            .cancel(&alice(), &parked.session_id, &parked.message_id)
            .await
            .unwrap(),
        CancelOutcome::Requested
    );
    let frames = parked.rest.await.unwrap();
    assert!(frames.contains(&Frame::Abort {
        reason: AbortReason::Cancelled
    }));
    assert_eq!(finish_of(&frames), FinishReason::Aborted);
    assert_eq!(deployment.saves(), 0);
    let view = running
        .session(&alice(), &HostContext::default(), &parked.session_id, 0)
        .await
        .unwrap();
    assert!(
        !view.turn_active,
        "the cancelled turn committed and released"
    );
}

#[tokio::test]
async fn a_stop_meant_for_an_earlier_turn_leaves_the_next_one_running() {
    let (_provider, config) = start_mock(vec![reply("First."), save_call(), reply("Saved.")]).await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    let first = converse(&assistant, say("hello")).await;
    let session_id = session_of(&first);
    let parked = until_card(&assistant, say_in(&session_id, "save it")).await;
    assert_eq!(
        assistant
            .cancel(&alice(), &session_id, &message_of(&first))
            .await
            .unwrap(),
        CancelOutcome::Idle,
        "the stop names a turn that already ended"
    );
    let outcome = assistant
        .answer(&alice(), &session_id, &parked.card, approve())
        .await
        .unwrap();
    assert_eq!(outcome, AnswerOutcome::Delivered);
    let frames = parked.rest.await.unwrap();
    assert_eq!(finish_of(&frames), FinishReason::Stop);
    assert_eq!(deployment.saves(), 1);
}

#[tokio::test]
async fn a_cancel_whose_broadcast_is_lost_arrives_with_the_renewal() {
    let (_provider, config) = start_mock(vec![save_call()]).await;
    let deployment = Deployment::default();
    let lease = LeaseConfig {
        duration: Duration::from_secs(5),
        renew_every: Duration::from_millis(100),
    };
    // Two replicas without a relay between them: only the durable request connects them.
    let build = |deployment: &Deployment| {
        Assistant::builder(NotesHost {
            saves: deployment.saves.clone(),
            panics: false,
        })
        .sessions(deployment.sessions.clone())
        .providers(deployment.providers.clone())
        .memories(deployment.memories.clone())
        .lease(lease)
        .env_bootstrap(Some(config.clone()))
        .build()
    };
    let running = build(&deployment);
    let other = build(&deployment);
    let parked = until_card(&running, say("save it")).await;
    assert_eq!(
        other
            .cancel(&alice(), &parked.session_id, &parked.message_id)
            .await
            .unwrap(),
        CancelOutcome::Requested
    );
    let frames = tokio::time::timeout(Duration::from_secs(5), parked.rest)
        .await
        .expect("the renewal delivers the cancel")
        .unwrap();
    assert!(frames.contains(&Frame::Abort {
        reason: AbortReason::Cancelled
    }));
}

#[tokio::test]
async fn a_turn_that_lost_its_lease_stops_and_never_runs_its_tool() {
    let (_provider, config) = start_mock(vec![save_call(), reply("Taken over.")]).await;
    let deployment = Deployment::default();
    // The first replica's store goes down long enough for its lease to lapse; a successor on a
    // healthy connection claims the session meanwhile.
    let outage = Flaky {
        inner: deployment.sessions.clone(),
        ..Flaky::default()
    };
    let lapsing = Assistant::builder(NotesHost {
        saves: deployment.saves.clone(),
        panics: false,
    })
    .sessions(outage.clone())
    .providers(deployment.providers.clone())
    .memories(deployment.memories.clone())
    .lease(LeaseConfig {
        duration: Duration::from_millis(300),
        renew_every: Duration::from_millis(100),
    })
    .env_bootstrap(Some(config.clone()))
    .build();
    let successor = deployment.replica(&config);
    let parked = until_card(&lapsing, say("save it")).await;
    outage.renewals_down.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let taken = converse(&successor, say_in(&parked.session_id, "anyone?")).await;
    assert_eq!(finish_of(&taken), FinishReason::Stop);
    // The approval can no longer reach the old turn: the session's turn is the successor's.
    assert!(
        lapsing
            .answer(&alice(), &parked.session_id, &parked.card, approve())
            .await
            .is_err()
    );
    outage.renewals_down.store(false, Ordering::SeqCst);
    let frames = tokio::time::timeout(Duration::from_secs(5), parked.rest)
        .await
        .expect("the heartbeat finds the lease lost")
        .unwrap();
    assert!(frames.contains(&Frame::Abort {
        reason: AbortReason::Superseded
    }));
    assert_eq!(finish_of(&frames), FinishReason::Aborted);
    assert_eq!(deployment.saves(), 0);
}

#[tokio::test]
async fn a_crashed_turns_checkpoint_stands_for_the_next_turn() {
    let (provider, config) = start_mock(vec![reply("Picking up.")]).await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    let store = deployment.sessions.clone();
    // A turn that recorded its message and a pending call, then its replica died.
    let token = Uuid::new_v4();
    store
        .create(&drawboy_host::store::NewSession {
            id: "s1".to_owned(),
            owner: alice(),
            title: "crashed".to_owned(),
            token,
            lease: Duration::from_millis(100),
            message_id: "m1".to_owned(),
        })
        .await
        .unwrap()
        .unwrap();
    let recorded = vec![
        drawboy::Entry::User(drawboy::UserEntry {
            message_id: "m1".to_owned(),
            content: vec![drawboy::UserContent::Text {
                text: "save it".to_owned(),
            }],
        }),
        drawboy::Entry::Assistant(drawboy::AssistantEntry {
            origin: drawboy::Origin {
                provider: "deepseek".to_owned(),
                model: config.model.clone(),
                wire: None,
            },
            content: vec![drawboy::AssistantContent::ToolCall(
                drawboy::ToolCallBlock {
                    call_id: "call_1".to_owned(),
                    name: "save_note".to_owned(),
                    input: json!({}),
                    provider: None,
                },
            )],
            end: drawboy::RoundEnd::ToolUse,
            usage: None,
        }),
        drawboy::Entry::ToolResult(drawboy::ToolResultEntry {
            call_id: "call_1".to_owned(),
            name: "save_note".to_owned(),
            mutating: true,
            asked: Some(drawboy::InteractionKind::Approval),
            outcome: drawboy::ToolOutcome::Unknown,
            output: json!({ "error": "the turn ended while this call was running" }),
            words: None,
            data: Vec::new(),
        }),
    ];
    let lease = Lease {
        session_id: "s1".to_owned(),
        token,
    };
    store
        .checkpoint(&lease, 0, &drawboy::encode_entries(&recorded))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let frames = converse(&assistant, say_in("s1", "did it save?")).await;
    assert!(matches!(
        frames.first(),
        Some(Frame::TurnStart { position: 3, .. })
    ));
    // The model read the crashed turn's record.
    let request = provider.requests().await.pop().unwrap().to_string();
    assert!(request.contains("the turn ended while this call was running"));
    let view = assistant
        .session(&alice(), &HostContext::default(), "s1", 0)
        .await
        .unwrap();
    assert_eq!(view.length, 5);
    assert_eq!(view.messages.len(), 4);
}

/// A session store with an outage switch: commits fail transiently a set number of times, and
/// renewals fail while `renewals_down` is set.
#[derive(Clone, Default)]
struct Flaky {
    inner: InMemorySessionStore,
    commit_failures: Arc<AtomicUsize>,
    renewals_down: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait]
impl SessionStore for Flaky {
    async fn create(
        &self,
        session: &drawboy_host::store::NewSession,
    ) -> Result<Option<drawboy_host::store::SessionMeta>, StoreError> {
        self.inner.create(session).await
    }

    async fn claim(&self, request: &ClaimRequest) -> Result<ClaimOutcome, StoreError> {
        self.inner.claim(request).await
    }

    async fn renew(&self, lease: &Lease, duration: Duration) -> Result<LeaseStatus, StoreError> {
        if self.renewals_down.load(Ordering::SeqCst) {
            return Err(StoreError::Transient(
                "the database is unreachable".to_owned(),
            ));
        }
        self.inner.renew(lease, duration).await
    }

    async fn checkpoint(
        &self,
        lease: &Lease,
        base: u32,
        entries: &[StoredEntry],
    ) -> Result<LeaseStatus, StoreError> {
        self.inner.checkpoint(lease, base, entries).await
    }

    async fn complete(
        &self,
        lease: &Lease,
        commit: &TurnCommit,
    ) -> Result<CompleteOutcome, StoreError> {
        if self
            .commit_failures
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err(StoreError::Transient(
                "the database is restarting".to_owned(),
            ));
        }
        self.inner.complete(lease, commit).await
    }

    async fn park(
        &self,
        lease: &Lease,
        interaction: Option<&drawboy::ParkedInteraction>,
    ) -> Result<LeaseStatus, StoreError> {
        self.inner.park(lease, interaction).await
    }

    async fn release(&self, lease: &Lease) -> Result<LeaseStatus, StoreError> {
        self.inner.release(lease).await
    }

    async fn request_cancel(
        &self,
        owner: &Principal,
        session_id: &str,
        message_id: &str,
    ) -> Result<CancelOutcome, StoreError> {
        self.inner
            .request_cancel(owner, session_id, message_id)
            .await
    }

    async fn meta(
        &self,
        owner: &Principal,
        session_id: &str,
    ) -> Result<Option<drawboy_host::store::SessionMeta>, StoreError> {
        self.inner.meta(owner, session_id).await
    }

    async fn read(
        &self,
        owner: &Principal,
        session_id: &str,
        since: u32,
    ) -> Result<Option<drawboy_host::store::SessionRead>, StoreError> {
        self.inner.read(owner, session_id, since).await
    }

    async fn list(
        &self,
        owner: &Principal,
        cursor: Option<&drawboy_host::SessionCursor>,
        limit: u32,
    ) -> Result<Vec<drawboy_host::SessionSummary>, StoreError> {
        self.inner.list(owner, cursor, limit).await
    }

    async fn search(
        &self,
        owner: &Principal,
        query: &str,
        limit: u32,
    ) -> Result<Vec<drawboy_host::SessionSearchHit>, StoreError> {
        self.inner.search(owner, query, limit).await
    }

    async fn delete(
        &self,
        owner: &Principal,
        session_id: &str,
    ) -> Result<DeleteOutcome, StoreError> {
        self.inner.delete(owner, session_id).await
    }
}

#[tokio::test]
async fn a_commit_storage_cannot_take_is_replayed_until_it_lands() {
    let (_provider, config) = start_mock(vec![reply("Noted.")]).await;
    let deployment = Deployment::default();
    let flaky = Flaky {
        inner: deployment.sessions.clone(),
        // More than the in-line retries absorb.
        commit_failures: Arc::new(AtomicUsize::new(4)),
        ..Flaky::default()
    };
    let assistant = Assistant::builder(NotesHost {
        saves: deployment.saves.clone(),
        panics: false,
    })
    .sessions(flaky.clone())
    .providers(deployment.providers.clone())
    .memories(deployment.memories.clone())
    .lease(LeaseConfig {
        duration: Duration::from_secs(5),
        renew_every: Duration::from_millis(100),
    })
    .env_bootstrap(Some(config.clone()))
    .build();
    let frames = converse(&assistant, say("hello")).await;
    assert!(
        frames
            .iter()
            .any(|frame| matches!(frame, Frame::Error { code, .. } if code == "commit_pending"))
    );
    let session_id = session_of(&frames);
    let mut committed = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let view = assistant
            .session(&alice(), &HostContext::default(), &session_id, 0)
            .await
            .unwrap();
        if !view.turn_active && view.length == 2 {
            committed = true;
            break;
        }
    }
    assert!(committed, "the replayed commit landed");
}

#[tokio::test]
async fn shutdown_cancels_running_turns_and_waits_for_their_commits() {
    let (_provider, config) = start_mock(vec![save_call()]).await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    let parked = until_card(&assistant, say("save it")).await;
    assert!(assistant.shutdown(Duration::from_secs(5)).await);
    let frames = parked.rest.await.unwrap();
    assert!(frames.contains(&Frame::Abort {
        reason: AbortReason::Shutdown
    }));
    let view = assistant
        .session(&alice(), &HostContext::default(), &parked.session_id, 0)
        .await
        .unwrap();
    assert!(!view.turn_active);
    assert!(matches!(
        assistant.start_turn(&alice(), say("more")).await,
        Err(TurnRefusal::ShuttingDown)
    ));
}

#[tokio::test]
async fn the_environments_configuration_is_adopted_into_the_store() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let assistant = Deployment::default().replica(&config);
    let overview = assistant.providers().overview().await.unwrap();
    assert!(overview.enabled);
    assert_eq!(overview.active, Some(drawboy::ProviderKind::Deepseek));
    assert!(overview.configs[0].has_api_key);
    assert!(assistant.status().await.unwrap().enabled);
}

#[tokio::test]
async fn a_stored_key_never_travels_to_another_endpoint() {
    let (_stored, config) = start_mock(Vec::new()).await;
    let (elsewhere, elsewhere_config) = start_mock(vec![completion("OK")]).await;
    let assistant = Deployment::default().replica(&config);
    let draft = ProviderDraft {
        kind: drawboy::ProviderKind::Deepseek,
        api_key: None,
        model: String::new(),
        base_url: elsewhere_config.base_url.clone().unwrap(),
        context_window: None,
        vision: false,
        reasoning_effort: None,
    };
    let test = assistant.providers().test(&draft).await.unwrap();
    assert!(!test.ok);
    assert_eq!(elsewhere.calls(), 0, "the stored key was not sent anywhere");
    assert!(matches!(
        assistant.providers().save(draft.clone()).await,
        Err(drawboy_host::ProviderError::Invalid(_))
    ));
    // With its own key the draft may go anywhere.
    let own = ProviderDraft {
        api_key: Some("another-key".to_owned()),
        ..draft
    };
    assert!(assistant.providers().test(&own).await.unwrap().ok);
}

#[tokio::test]
async fn the_remember_tool_writes_memory_the_next_turn_reads() {
    let (provider, config) = start_mock(vec![
        sse(&[
            tool_call_parts(
                0,
                Some("c1"),
                Some("remember"),
                r#"{"content":"The user prefers metric units.","kind":"preference","scope":"platform"}"#,
            ),
            finish_chunk_with_usage("tool_calls", 100, 5),
        ]),
        reply("I'll remember."),
        reply("Metric it is."),
    ])
    .await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    let first = converse(&assistant, say("Always use metric units.")).await;
    let session_id = session_of(&first);
    let entries = assistant.memory().list(None, None).await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, MemoryKind::Preference);
    assert_eq!(
        entries[0].source_session.as_deref(),
        Some(session_id.as_str())
    );
    converse(&assistant, say("How tall is it?")).await;
    let request = provider.requests().await.pop().unwrap().to_string();
    assert!(request.contains("The user prefers metric units."));
    // The operator's path shares the validation.
    assert!(matches!(
        assistant
            .memory()
            .create(MemoryDraft {
                scope: MemoryScope::Scoped,
                scope_key: None,
                kind: MemoryKind::Fact,
                content: "x".to_owned(),
            })
            .await,
        Err(drawboy_host::MemoryError::Invalid(_))
    ));
}

#[tokio::test]
async fn a_manual_compaction_folds_and_reads_back_with_its_seam() {
    let long = "x".repeat(20_000);
    let mut responses: Vec<ScriptedResponse> = (0..4).map(|_| reply(&long)).collect();
    responses.push(completion("They wrote four long notes."));
    let (_provider, config) = start_mock(responses).await;
    let assistant = Deployment::default().replica(&config);
    let mut session_id: Option<String> = None;
    for _ in 0..4 {
        let request = match &session_id {
            Some(id) => say_in(id, &long),
            None => say(&long),
        };
        session_id = Some(session_of(&converse(&assistant, request).await));
    }
    let session_id = session_id.unwrap();
    let compaction = assistant
        .compact(&alice(), &session_id, None)
        .await
        .unwrap();
    assert!(compaction.compacted);
    assert_eq!(
        compaction.memo.as_deref(),
        Some("They wrote four long notes.")
    );
    let view = assistant
        .session(&alice(), &HostContext::default(), &session_id, 0)
        .await
        .unwrap();
    assert!(matches!(
        view.messages.last(),
        Some(UiMessage::Compaction { .. })
    ));
    assert_eq!(view.length, 8, "a fold never removes entries");
}

#[tokio::test]
async fn an_unreadable_transcript_refuses_the_turn_without_writing() {
    let (_provider, config) = start_mock(vec![reply("never")]).await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    let store = deployment.sessions.clone();
    let token = Uuid::new_v4();
    store
        .create(&drawboy_host::store::NewSession {
            id: "s1".to_owned(),
            owner: alice(),
            title: "future".to_owned(),
            token,
            lease: Duration::from_secs(60),
            message_id: "m1".to_owned(),
        })
        .await
        .unwrap()
        .unwrap();
    let future = StoredEntry {
        format: 99,
        body: "{}".to_owned(),
    };
    let lease = Lease {
        session_id: "s1".to_owned(),
        token,
    };
    store
        .complete(
            &lease,
            &TurnCommit {
                base: 0,
                entries: vec![future.clone()],
                folds: Vec::new(),
                occupancy: None,
                active_groups: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        assistant.start_turn(&alice(), say_in("s1", "hello")).await,
        Err(TurnRefusal::Unreadable(_))
    ));
    let read = store.read(&alice(), "s1", 0).await.unwrap().unwrap();
    assert_eq!(read.entries, [future], "nothing was overwritten");
    assert!(!read.meta.turn_active, "the lease was released");
}

#[tokio::test]
async fn a_panicking_host_hook_releases_the_lease() {
    let (_provider, config) = start_mock(vec![reply("First.")]).await;
    let deployment = Deployment::default();
    let session_id = session_of(&converse(&deployment.replica(&config), say("first")).await);
    let broken = Assistant::builder(NotesHost {
        saves: deployment.saves.clone(),
        panics: true,
    })
    .sessions(deployment.sessions.clone())
    .providers(deployment.providers.clone())
    .memories(deployment.memories.clone())
    .build();
    assert!(matches!(
        broken
            .start_turn(&alice(), say_in(&session_id, "again"))
            .await,
        Err(TurnRefusal::Internal)
    ));
    // The recovery settles the lease behind the refusal.
    let mut released = false;
    for _ in 0..50 {
        let view = broken
            .session(&alice(), &HostContext::default(), &session_id, 0)
            .await
            .unwrap();
        if !view.turn_active {
            released = true;
            assert_eq!(view.length, 2, "nothing was written");
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(released);
}

#[tokio::test]
async fn provider_settings_resolve_with_their_facts() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let assistant = Deployment::default().replica(&config);
    let saved = assistant
        .providers()
        .save(ProviderDraft {
            kind: drawboy::ProviderKind::Deepseek,
            api_key: None,
            model: String::new(),
            base_url: config.base_url.clone().unwrap(),
            context_window: Some(64_000),
            vision: false,
            reasoning_effort: None,
        })
        .await
        .unwrap();
    assert_eq!(saved.probe_error, None, "DeepSeek reports nothing to probe");
    let view = &saved.overview.configs[0];
    assert_eq!(view.profile.window, 64_000);
    assert_eq!(
        view.settings,
        ModelSettings {
            context_window: Some(64_000),
            ..ModelSettings::default()
        }
    );
    assert!(
        view.has_api_key,
        "the stored key stays for its own endpoint"
    );
}

fn offer(model: &str, label: &str) -> OfferDraft {
    OfferDraft {
        kind: ProviderKind::Deepseek,
        model: model.to_owned(),
        label: label.to_owned(),
    }
}

fn choosing(request: ChatRequest, model: &str) -> ChatRequest {
    ChatRequest {
        model: Some(model.to_owned()),
        ..request
    }
}

/// A model no data layer knows: it resolves to the provider's conservative default window.
const UNKNOWN_MODEL: &str = "deepseek-tiny";

#[tokio::test]
async fn the_status_offers_the_default_beside_the_operators_models() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let assistant = Deployment::default().replica(&config);
    let status = assistant.status().await.unwrap();
    assert!(status.enabled);
    assert_eq!(
        status.default_model.as_deref(),
        Some("deepseek/deepseek-v4-pro")
    );
    assert_eq!(status.models.len(), 1, "nothing offered: the default alone");
    assert_eq!(
        status.models[0].label, "deepseek-v4-pro",
        "an unlabelled default reads as its model id"
    );

    assistant
        .providers()
        .offer(vec![offer(UNKNOWN_MODEL, "Tiny")])
        .await
        .unwrap();
    let status = assistant.status().await.unwrap();
    let listed: Vec<(&str, &str)> = status
        .models
        .iter()
        .map(|choice| (choice.id.as_str(), choice.label.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("deepseek/deepseek-v4-pro", "deepseek-v4-pro"),
            ("deepseek/deepseek-tiny", "Tiny"),
        ],
        "a default the operator did not list comes first"
    );
    assert_eq!(
        status.models[1].context_window,
        ProviderKind::Deepseek.profile().default_context_window,
        "each model resolves its own profile"
    );

    assistant
        .providers()
        .offer(vec![
            offer(UNKNOWN_MODEL, "Tiny"),
            offer("deepseek-v4-pro", "Deep"),
        ])
        .await
        .unwrap();
    let status = assistant.status().await.unwrap();
    let labels: Vec<&str> = status
        .models
        .iter()
        .map(|choice| choice.label.as_str())
        .collect();
    assert_eq!(
        labels,
        ["Tiny", "Deep"],
        "a listed default takes its place and its label"
    );
    assert_eq!(
        status.default_model.as_deref(),
        Some("deepseek/deepseek-v4-pro")
    );

    assistant
        .providers()
        .set_state(Some(false), None)
        .await
        .unwrap();
    let status = assistant.status().await.unwrap();
    assert!(!status.enabled);
    assert!(status.models.is_empty(), "switched off: nothing to choose");
    assert_eq!(status.default_model, None);
}

#[tokio::test]
async fn a_turn_runs_on_the_model_it_names_and_the_session_remembers_it() {
    let (provider, config) = start_mock(vec![reply("Tiny."), reply("Default.")]).await;
    let deployment = Deployment::default();
    let assistant = deployment.replica(&config);
    assistant
        .providers()
        .offer(vec![offer(UNKNOWN_MODEL, "Tiny")])
        .await
        .unwrap();

    let first = converse(&assistant, choosing(say("hi"), "deepseek/deepseek-tiny")).await;
    assert_eq!(finish_of(&first), FinishReason::Stop);
    let session_id = session_of(&first);
    assert_eq!(
        provider.requests().await[0]["model"],
        UNKNOWN_MODEL,
        "the turn ran on the model it named"
    );
    let view = assistant
        .session(&alice(), &HostContext::default(), &session_id, 0)
        .await
        .unwrap();
    assert_eq!(view.model.as_deref(), Some("deepseek/deepseek-tiny"));
    assert_eq!(
        view.context.window,
        Some(ProviderKind::Deepseek.profile().default_context_window),
        "the gauge measures against the model the session continues on"
    );
    assert!(
        deployment
            .usage
            .records()
            .iter()
            .all(|record| record.model == UNKNOWN_MODEL),
        "usage is recorded against the model that ran"
    );

    // A turn naming no model runs on the default, and the session follows it.
    converse(&assistant, say_in(&session_id, "again")).await;
    assert_eq!(provider.requests().await[1]["model"], "deepseek-v4-pro");
    let view = assistant
        .session(&alice(), &HostContext::default(), &session_id, 0)
        .await
        .unwrap();
    assert_eq!(view.model.as_deref(), Some("deepseek/deepseek-v4-pro"));
    assert_eq!(view.context.window, Some(1_000_000));
}

#[tokio::test]
async fn a_model_nobody_offers_is_refused_before_the_turn_exists() {
    let (provider, config) = start_mock(vec![reply("never")]).await;
    let assistant = Deployment::default().replica(&config);
    assert!(matches!(
        assistant
            .start_turn(&alice(), choosing(say("hi"), "deepseek/deepseek-v4-flash"))
            .await,
        Err(TurnRefusal::ModelUnavailable(id)) if id == "deepseek/deepseek-v4-flash"
    ));
    // Withdrawn after a client read the status: refused the same way.
    assistant
        .providers()
        .offer(vec![offer("deepseek-v4-flash", "Fast")])
        .await
        .unwrap();
    assistant.providers().offer(Vec::new()).await.unwrap();
    assert!(matches!(
        assistant
            .start_turn(
                &alice(),
                choosing(say_in("s1", "hi"), "deepseek/deepseek-v4-flash")
            )
            .await,
        Err(TurnRefusal::ModelUnavailable(_))
    ));
    assert_eq!(provider.calls(), 0, "nothing reached the provider");
    assert!(
        matches!(
            assistant
                .session(&alice(), &HostContext::default(), "s1", 0)
                .await,
            Err(SessionError::NotFound)
        ),
        "nothing was recorded"
    );
}

#[tokio::test]
async fn a_manual_compaction_folds_for_the_model_it_names() {
    let long = "x".repeat(20_000);
    let mut responses: Vec<ScriptedResponse> = (0..4).map(|_| reply(&long)).collect();
    responses.push(completion("They wrote four long notes."));
    let (provider, config) = start_mock(responses).await;
    let assistant = Deployment::default().replica(&config);
    assistant
        .providers()
        .offer(vec![offer(UNKNOWN_MODEL, "Tiny")])
        .await
        .unwrap();
    let mut session_id: Option<String> = None;
    for _ in 0..4 {
        let request = match &session_id {
            Some(id) => say_in(id, &long),
            None => say(&long),
        };
        session_id = Some(session_of(&converse(&assistant, request).await));
    }
    let session_id = session_id.unwrap();
    assert!(matches!(
        assistant
            .compact(&alice(), &session_id, Some("deepseek/nowhere"))
            .await,
        Err(CompactError::ModelUnavailable(_))
    ));
    let compaction = assistant
        .compact(&alice(), &session_id, Some("deepseek/deepseek-tiny"))
        .await
        .unwrap();
    assert!(compaction.compacted);
    assert_eq!(
        compaction.context.window,
        Some(ProviderKind::Deepseek.profile().default_context_window),
        "the fold is sized for the model it names"
    );
    assert_eq!(
        provider.requests().await.last().unwrap()["model"],
        UNKNOWN_MODEL,
        "and that model writes the memo"
    );
}

#[tokio::test]
async fn an_offer_names_usable_providers_once() {
    let (_provider, config) = start_mock(Vec::new()).await;
    let assistant = Deployment::default().replica(&config);
    let refused = async |drafts: Vec<OfferDraft>| {
        matches!(
            assistant.providers().offer(drafts).await,
            Err(ProviderError::Invalid(_))
        )
    };
    assert!(
        refused(vec![OfferDraft {
            kind: ProviderKind::Anthropic,
            model: "claude-fable-5-1".to_owned(),
            label: String::new(),
        }])
        .await,
        "a provider with no configuration"
    );
    assert!(
        refused(vec![offer("  ", "Blank")]).await,
        "a blank model id"
    );
    assert!(
        refused(vec![
            offer("deepseek-v4-flash", "A"),
            offer("deepseek-v4-flash", "B")
        ])
        .await,
        "a model offered twice"
    );
    assistant
        .providers()
        .save(ProviderDraft {
            kind: ProviderKind::Openai,
            api_key: Some(String::new()),
            model: String::new(),
            base_url: String::new(),
            context_window: None,
            vision: false,
            reasoning_effort: None,
        })
        .await
        .unwrap();
    assert!(
        refused(vec![OfferDraft {
            kind: ProviderKind::Openai,
            model: "gpt-5.6".to_owned(),
            label: String::new(),
        }])
        .await,
        "a provider that has no key"
    );
    let saved = assistant
        .providers()
        .offer(vec![offer(" deepseek-v4-flash ", "  ")])
        .await
        .unwrap();
    assert_eq!(saved.probe_error, None, "DeepSeek reports nothing to probe");
    let offered = &saved.overview.offered[0];
    assert_eq!(offered.id, "deepseek/deepseek-v4-flash");
    assert_eq!(
        offered.label, "deepseek-v4-flash",
        "a blank label is the model id"
    );
}
