//! The fence around a turn when its store or its replica fails: a lapsed lease stops it, a crashed one
//! leaves its checkpoint, and a commit the store cannot take yet is replayed until it lands.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use drawboy::mock::start_mock;
use drawboy::{
    AbortReason, AssistantContent, AssistantEntry, CommitFailure, Entry, FinishReason, Frame,
    Interaction, Origin, RoundEnd, StoredEntry, ToolCallBlock, ToolOutcome, ToolResultEntry,
    TurnErrorCode, UserContent, UserEntry, encode_entries,
};
use drawboy_host::in_memory::InMemorySessionStore;
use drawboy_host::store::{
    ClaimOutcome, ClaimRequest, CompleteOutcome, Lease, LeaseStatus, NewSession, SessionMeta,
    SessionRead, SessionStore, StoreError, TurnCommit,
};
use drawboy_host::{
    Assistant, CancelOutcome, DeleteOutcome, LeaseConfig, Models, Principal, SessionCursor,
    SessionSearchHit, SessionSummary,
};
use serde_json::json;
use uuid::Uuid;

use common::{
    Deployment, NotesHost, alice, approve, converse, finish_of, reply, save_call, say, say_in,
    session_of, until_card,
};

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
        Models::managed(deployment.providers.clone()).with_seed(config.clone()),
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
        .create(&NewSession {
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
        Entry::User(UserEntry {
            message_id: "m1".to_owned(),
            content: vec![UserContent::Text {
                text: "save it".to_owned(),
            }],
        }),
        Entry::Assistant(AssistantEntry {
            origin: Origin {
                provider: "deepseek".to_owned(),
                model: config.model().to_owned(),
                wire: None,
            },
            content: vec![AssistantContent::ToolCall(ToolCallBlock {
                call_id: "call_1".to_owned(),
                name: "save_note".to_owned(),
                input: json!({}),
                provider: None,
            })],
            end: RoundEnd::ToolUse,
            usage: None,
        }),
        Entry::ToolResult(ToolResultEntry {
            call_id: "call_1".to_owned(),
            name: "save_note".to_owned(),
            mutating: true,
            interactions: Vec::new(),
            outcome: ToolOutcome::Unknown,
            output: json!({ "outcome": "unknown: it may have taken effect" }),
            display: None,
            images: vec![],
            data: Vec::new(),
        }),
    ];
    let lease = Lease {
        session_id: "s1".to_owned(),
        token,
    };
    store
        .checkpoint(&lease, 0, &encode_entries(&recorded))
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
    renewals_down: Arc<AtomicBool>,
}

#[async_trait]
impl SessionStore for Flaky {
    async fn create(&self, session: &NewSession) -> Result<Option<SessionMeta>, StoreError> {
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
        interaction: Option<&Interaction>,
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
    ) -> Result<Option<SessionMeta>, StoreError> {
        self.inner.meta(owner, session_id).await
    }

    async fn read(
        &self,
        owner: &Principal,
        session_id: &str,
        since: u32,
    ) -> Result<Option<SessionRead>, StoreError> {
        self.inner.read(owner, session_id, since).await
    }

    async fn list(
        &self,
        owner: &Principal,
        cursor: Option<&SessionCursor>,
        limit: u32,
    ) -> Result<Vec<SessionSummary>, StoreError> {
        self.inner.list(owner, cursor, limit).await
    }

    async fn search(
        &self,
        owner: &Principal,
        query: &str,
        limit: u32,
    ) -> Result<Vec<SessionSearchHit>, StoreError> {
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
        Models::managed(deployment.providers.clone()).with_seed(config.clone()),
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
