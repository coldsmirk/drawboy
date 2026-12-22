//! The runtime end to end: turns over a real HTTP mock provider, on the in-memory stores — two
//! assistants sharing them play two replicas of one deployment.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use drawboy::mock::{
    ScriptedResponse, completion, finish_chunk_with_usage, sse, start_mock, tool_call_parts,
};
use drawboy::{
    AbortReason, CommitFailure, FinishReason, Frame, InteractionAnswer, MemoryKind, RequestPurpose,
    StoredEntry, TurnErrorCode, UiMessage,
};
use drawboy_host::in_memory::{InMemoryRelay, InMemorySessionStore};
use drawboy_host::store::{
    ClaimOutcome, ClaimRequest, CompleteOutcome, Lease, LeaseStatus, Published, Relay,
    RelayedAnswer, SessionStore, StoreError, TurnCommit,
};
use drawboy_host::{
    AnswerError, AnswerOutcome, Assistant, CancelOutcome, CompactRequest, DeleteOutcome,
    LeaseConfig, MemoryDraft, Models, Principal, RelaySink, SessionError, TurnRefusal,
};
use serde_json::json;
use uuid::Uuid;

use common::{
    Deployment, NotesHost, alice, approve, converse, finish_of, message_of, reply, save_call, say,
    say_in, session_of, until_card,
};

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

    let view = assistant.session(&alice(), &session_id, 0).await.unwrap();
    assert_eq!(view.title.as_deref(), Some("Remember the milk"));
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
    let turn = assistant.session(&alice(), &session_id, 2).await.unwrap();
    assert_eq!(turn.since, 2);
    assert_eq!(turn.messages.len(), 2);
    assert!(matches!(
        assistant.session(&alice(), &session_id, 1).await,
        Err(SessionError::NotATurnBoundary)
    ));
}

#[tokio::test]
async fn a_client_minted_session_id_is_honored_and_reconcilable() {
    let (_provider, config) = start_mock(vec![reply("Hi.")]).await;
    let assistant = Deployment::default().replica(&config);
    let request = {
        let mut request = say("hello");
        request.session_id = Some("client-session-1".to_owned());
        request.message_id = Some("client-message-1".to_owned());
        request
    };
    let frames = converse(&assistant, request).await;
    assert_eq!(session_of(&frames), "client-session-1");
    let view = assistant
        .session(&alice(), "client-session-1", 0)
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
        assistant.session(&bob, &session_id, 0).await,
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
                    InteractionAnswer::Question(drawboy::QuestionAnswer::default())
                )
                .await,
            Err(AnswerError::Invalid(_))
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
        Assistant::builder(
            NotesHost(deployment.saves.clone()),
            deployment.sessions.clone(),
            Models::managed(deployment.providers.clone()).seeded_by(config.clone()),
        )
        .memory(deployment.memories.clone())
        .relay(relay.clone())
        .lease(lease)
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
        .session(&alice(), &parked.session_id, 0)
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
        Assistant::builder(
            NotesHost(deployment.saves.clone()),
            deployment.sessions.clone(),
            Models::managed(deployment.providers.clone()).seeded_by(config.clone()),
        )
        .memory(deployment.memories.clone())
        .lease(lease)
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
    let lapsing = Assistant::builder(
        NotesHost(deployment.saves.clone()),
        outage.clone(),
        Models::managed(deployment.providers.clone()).seeded_by(config.clone()),
    )
    .memory(deployment.memories.clone())
    .lease(LeaseConfig {
        duration: Duration::from_millis(300),
        renew_every: Duration::from_millis(100),
    })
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
            title: Some("crashed".to_owned()),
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
                model: config.model().to_owned(),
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
            interactions: Vec::new(),
            outcome: drawboy::ToolOutcome::Unknown,
            output: json!({ "outcome": "unknown: it may have taken effect" }),
            display: None,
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
    assert!(request.contains("it may have taken effect"));
    let view = assistant.session(&alice(), "s1", 0).await.unwrap();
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
        interaction: Option<&drawboy::Interaction>,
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
    let assistant = Assistant::builder(
        NotesHost(deployment.saves.clone()),
        flaky.clone(),
        Models::managed(deployment.providers.clone()).seeded_by(config.clone()),
    )
    .memory(deployment.memories.clone())
    .lease(LeaseConfig {
        duration: Duration::from_secs(5),
        renew_every: Duration::from_millis(100),
    })
    .build();
    let frames = converse(&assistant, say("hello")).await;
    assert!(
        frames
            .iter()
            .any(|frame| matches!(frame, Frame::Error { code, .. } if *code == TurnErrorCode::Commit(CommitFailure::Pending)))
    );
    let session_id = session_of(&frames);
    let mut committed = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let view = assistant.session(&alice(), &session_id, 0).await.unwrap();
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
        .session(&alice(), &parked.session_id, 0)
        .await
        .unwrap();
    assert!(!view.turn_active);
    assert!(matches!(
        assistant.start_turn(&alice(), say("more")).await,
        Err(TurnRefusal::ShuttingDown)
    ));
}

#[tokio::test]
async fn the_remember_tool_writes_memory_the_next_turn_reads() {
    let (provider, config) = start_mock(vec![
        sse(&[
            tool_call_parts(
                0,
                Some("c1"),
                Some("remember"),
                r#"{"content":"The user prefers metric units.","kind":"preference","scope":"global"}"#,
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
    let entries = assistant.memory().unwrap().list(None, None).await.unwrap();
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
            .unwrap()
            .create(MemoryDraft::scoped(" ", MemoryKind::Fact, "x"))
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
        .compact(&alice(), CompactRequest::new(&session_id))
        .await
        .unwrap();
    assert!(compaction.compacted);
    assert_eq!(
        compaction.memo.as_deref(),
        Some("They wrote four long notes.")
    );
    let view = assistant.session(&alice(), &session_id, 0).await.unwrap();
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
            title: Some("future".to_owned()),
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
