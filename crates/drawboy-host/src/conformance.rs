//! The port conformance suite: the contracts of [`crate::store`] as checks any implementation
//! runs against itself. An adapter's test suite calls each check with a factory for a fresh,
//! empty store:
//!
//! ```ignore
//! #[tokio::test]
//! async fn sessions_conform() {
//!     drawboy_host::conformance::sessions(|| async { MySessionStore::new(fresh_pool().await) })
//!         .await;
//! }
//! ```
//!
//! A check panics on the first broken contract, naming it.

use std::time::Duration;

use drawboy::{
    CompactionMode, FoldRecord, Interaction, InteractionAnswer, MemoryKind, MemoryScope,
    MemorySettings, ModelFacts, ModelSettings, Occupancy, Question, QuestionOption, StoredEntry,
    UsageSource, Verdict,
};
use uuid::Uuid;

use crate::principal::Principal;
use crate::store::{
    Adoption, AssistantState, CancelOutcome, ClaimOutcome, ClaimRequest, CompleteOutcome,
    DeleteOutcome, FoldRow, InsertOutcome, KeyUpdate, Lease, LeaseStatus, MeasuredModel,
    MemoryStore, NewMemory, NewSession, OfferedModel, ProviderConfig, ProviderStore,
    ProviderUpdate, PutOutcome, Relay, RelayedAnswer, SessionCursor, SessionStart, SessionStore,
    StoreError, TurnCommit,
};

/// A generous lease: long enough that no check races its expiry.
const LEASE: Duration = Duration::from_secs(60);

/// The lease the expiry check lets lapse (the store's own clock decides, so it is real time).
const SHORT_LEASE: Duration = Duration::from_millis(400);

fn owner() -> Principal {
    Principal::new("alice")
}

fn stranger() -> Principal {
    Principal::new("mallory")
}

/// An entry body: storage treats it as opaque JSON text — including a NUL escape, which some
/// JSON column types refuse.
fn entry(label: &str) -> StoredEntry {
    StoredEntry {
        format: 1,
        body: format!(r#"{{"kind":"user","label":"{label}","nul":"a\u0000b"}}"#),
    }
}

fn entries(labels: &[&str]) -> Vec<StoredEntry> {
    labels.iter().map(|label| entry(label)).collect()
}

fn fold(at: u32, upto: u32, memo: &str) -> FoldRow {
    let record = FoldRecord {
        at,
        upto,
        mode: CompactionMode::Summary,
        memo: Some(memo.to_owned()),
        ledger: Vec::new(),
    };
    FoldRow {
        at,
        upto,
        record: record.encode(),
    }
}

fn new_session(id: &str, token: Uuid, lease: Duration) -> NewSession {
    NewSession {
        id: id.to_owned(),
        owner: owner(),
        title: Some(format!("title of {id}")),
        token,
        lease,
        message_id: format!("{id}-m1"),
    }
}

fn claim(id: &str, token: Uuid, message_id: Option<&str>) -> ClaimRequest {
    ClaimRequest {
        session_id: id.to_owned(),
        owner: owner(),
        token,
        lease: LEASE,
        message_id: message_id.map(str::to_owned),
    }
}

fn lease(id: &str, token: Uuid) -> Lease {
    Lease {
        session_id: id.to_owned(),
        token,
    }
}

/// The gauge a test commit leaves: an estimate, so a store that drops the source shows.
const OCCUPANCY: Occupancy = Occupancy {
    tokens: 1_000,
    source: UsageSource::Estimated,
};

fn commit(base: u32, labels: &[&str]) -> TurnCommit {
    TurnCommit {
        base,
        entries: entries(labels),
        folds: Vec::new(),
        occupancy: Some(OCCUPANCY),
        active_groups: vec!["export".to_owned()],
    }
}

async fn claimed(store: &impl SessionStore, request: &ClaimRequest) -> SessionStart {
    match store.claim(request).await.expect("claim") {
        ClaimOutcome::Claimed(start) => *start,
        other => panic!("expected the claim to succeed, got {other:?}"),
    }
}

/// Create a session holding `token`'s lease and commit its first turn.
async fn session_with_turn(store: &impl SessionStore, id: &str) {
    let token = Uuid::new_v4();
    store
        .create(&new_session(id, token, LEASE))
        .await
        .expect("create")
        .expect("a fresh id");
    let outcome = store
        .complete(&lease(id, token), &commit(0, &["u1", "a1"]))
        .await
        .expect("complete");
    assert_eq!(outcome, CompleteOutcome::Committed);
}

/// Every [`SessionStore`] contract.
pub async fn sessions<S, F, Fut>(make: F)
where
    S: SessionStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    create_holds_the_lease_and_replays(&make().await).await;
    claims_are_exclusive_owner_scoped_and_replayable(&make().await).await;
    an_expired_lease_is_claimable(&make().await).await;
    renewals_and_writes_are_fenced_on_the_token(&make().await).await;
    checkpoints_replace_the_turns_entries(&make().await).await;
    commits_release_and_report_their_outcome(&make().await).await;
    claims_read_from_the_latest_watermark(&make().await).await;
    releases_keep_the_entries(&make().await).await;
    cancels_reach_the_running_turn(&make().await).await;
    parked_cards_are_fenced_and_cleared(&make().await).await;
    a_release_leaves_no_conversation_that_never_began(&make().await).await;
    reads_start_where_asked(&make().await).await;
    lists_page_and_search_per_owner(&make().await).await;
    deletes_respect_the_lease_and_the_owner(&make().await).await;
}

async fn create_holds_the_lease_and_replays(store: &impl SessionStore) {
    let token = Uuid::new_v4();
    let meta = store
        .create(&new_session("s1", token, LEASE))
        .await
        .unwrap()
        .expect("create: a fresh id is created");
    assert_eq!(meta.owner, owner());
    assert_eq!(meta.length, 0, "create: an empty transcript");
    assert!(
        meta.turn_active,
        "create: the session is born holding its lease"
    );
    assert_eq!(meta.turn_message_id.as_deref(), Some("s1-m1"));
    assert_eq!(meta.last_message_id, None);
    let replay = store
        .create(&new_session("s1", token, LEASE))
        .await
        .unwrap();
    assert!(replay.is_some(), "create: the same token replays");
    let taken = store
        .create(&new_session("s1", Uuid::new_v4(), LEASE))
        .await
        .unwrap();
    assert!(taken.is_none(), "create: another token finds the id taken");
    assert!(
        store.meta(&stranger(), "s1").await.unwrap().is_none(),
        "create: another owner cannot see the session"
    );
}

async fn claims_are_exclusive_owner_scoped_and_replayable(store: &impl SessionStore) {
    session_with_turn(store, "s1").await;
    let first = Uuid::new_v4();
    let start = claimed(store, &claim("s1", first, Some("m2"))).await;
    assert_eq!(start.meta.length, 2);
    assert!(start.meta.turn_active);
    assert_eq!(start.meta.turn_message_id.as_deref(), Some("m2"));
    assert!(
        matches!(
            store
                .claim(&claim("s1", Uuid::new_v4(), Some("m3")))
                .await
                .unwrap(),
            ClaimOutcome::Busy
        ),
        "claim: a held lease refuses another token"
    );
    claimed(store, &claim("s1", first, Some("m2"))).await;
    let mut foreign = claim("s1", Uuid::new_v4(), None);
    foreign.owner = stranger();
    assert!(
        matches!(store.claim(&foreign).await.unwrap(), ClaimOutcome::NotFound),
        "claim: another owner finds nothing"
    );
    assert!(matches!(
        store
            .claim(&claim("missing", Uuid::new_v4(), None))
            .await
            .unwrap(),
        ClaimOutcome::NotFound
    ));
}

async fn an_expired_lease_is_claimable(store: &impl SessionStore) {
    let token = Uuid::new_v4();
    store
        .create(&new_session("s1", token, SHORT_LEASE))
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(SHORT_LEASE * 2).await;
    let meta = store.meta(&owner(), "s1").await.unwrap().unwrap();
    assert!(!meta.turn_active, "expiry: a lapsed lease is not active");
    let successor = Uuid::new_v4();
    claimed(store, &claim("s1", successor, Some("m2"))).await;
    assert_eq!(
        store.renew(&lease("s1", token), LEASE).await.unwrap(),
        LeaseStatus::Lost,
        "expiry: the lapsed token lost the lease to its successor"
    );
}

async fn renewals_and_writes_are_fenced_on_the_token(store: &impl SessionStore) {
    let token = Uuid::new_v4();
    store
        .create(&new_session("s1", token, LEASE))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.renew(&lease("s1", token), LEASE).await.unwrap(),
        LeaseStatus::Held
    );
    let stale = lease("s1", Uuid::new_v4());
    assert_eq!(store.renew(&stale, LEASE).await.unwrap(), LeaseStatus::Lost);
    assert_eq!(
        store.checkpoint(&stale, 0, &entries(&["x"])).await.unwrap(),
        LeaseStatus::Lost,
        "fence: a stale token's checkpoint is refused"
    );
    assert_eq!(
        store.complete(&stale, &commit(0, &["x"])).await.unwrap(),
        CompleteOutcome::Superseded,
        "fence: a stale token's commit is refused"
    );
    assert_eq!(store.release(&stale).await.unwrap(), LeaseStatus::Lost);
    let meta = store.meta(&owner(), "s1").await.unwrap().unwrap();
    assert_eq!(
        meta.length, 0,
        "fence: nothing a stale token sent was written"
    );
    assert!(meta.turn_active);
}

async fn checkpoints_replace_the_turns_entries(store: &impl SessionStore) {
    session_with_turn(store, "s1").await;
    let token = Uuid::new_v4();
    claimed(store, &claim("s1", token, Some("m2"))).await;
    let held = lease("s1", token);
    assert_eq!(
        store
            .checkpoint(&held, 2, &entries(&["u2", "a2", "r2-intent"]))
            .await
            .unwrap(),
        LeaseStatus::Held
    );
    let meta = store.meta(&owner(), "s1").await.unwrap().unwrap();
    assert_eq!(meta.length, 5, "checkpoint: the turn's entries count");
    assert_eq!(
        meta.last_message_id.as_deref(),
        Some("m2"),
        "checkpoint: the recorded message is delivered"
    );
    assert!(meta.turn_active, "checkpoint: the lease stays held");
    store
        .checkpoint(&held, 2, &entries(&["u2", "a2", "r2-result", "a3"]))
        .await
        .unwrap();
    let read = store.read(&owner(), "s1", 0).await.unwrap().unwrap();
    assert_eq!(
        read.entries,
        entries(&["u1", "a1", "u2", "a2", "r2-result", "a3"]),
        "checkpoint: a later checkpoint supersedes the turn's earlier one"
    );
    assert!(
        store.checkpoint(&held, 9, &entries(&["x"])).await.is_err(),
        "checkpoint: a base past the end is refused"
    );
}

async fn commits_release_and_report_their_outcome(store: &impl SessionStore) {
    session_with_turn(store, "s1").await;
    let token = Uuid::new_v4();
    claimed(store, &claim("s1", token, Some("m2"))).await;
    let held = lease("s1", token);
    let mut turn = commit(2, &["u2", "a2"]);
    turn.folds = vec![fold(4, 2, "the first turn")];
    assert_eq!(
        store.complete(&held, &turn).await.unwrap(),
        CompleteOutcome::Committed
    );
    assert_eq!(
        store.complete(&held, &turn).await.unwrap(),
        CompleteOutcome::AlreadyCommitted,
        "commit: a replay of a landed commit says so"
    );
    let meta = store.meta(&owner(), "s1").await.unwrap().unwrap();
    assert_eq!(meta.length, 4);
    assert!(!meta.turn_active, "commit: the lease is released");
    assert_eq!(meta.turn_message_id, None);
    assert_eq!(meta.last_message_id.as_deref(), Some("m2"));
    assert_eq!(
        meta.occupancy,
        Some(OCCUPANCY),
        "commit: the gauge keeps its source"
    );
    assert_eq!(meta.active_groups, ["export"]);
    let read = store.read(&owner(), "s1", 0).await.unwrap().unwrap();
    assert_eq!(read.folds, [fold(4, 2, "the first turn")]);
    claimed(store, &claim("s1", Uuid::new_v4(), Some("m3"))).await;
    assert_eq!(
        store.complete(&held, &turn).await.unwrap(),
        CompleteOutcome::AlreadyCommitted,
        "commit: an old token's landed commit stays recognizable after a new claim"
    );
}

async fn claims_read_from_the_latest_watermark(store: &impl SessionStore) {
    session_with_turn(store, "s1").await;
    let token = Uuid::new_v4();
    claimed(store, &claim("s1", token, Some("m2"))).await;
    let mut turn = commit(2, &["u2", "a2", "u3", "a3"]);
    turn.folds = vec![fold(2, 2, "first"), fold(6, 4, "second")];
    store.complete(&lease("s1", token), &turn).await.unwrap();
    let start = claimed(store, &claim("s1", Uuid::new_v4(), Some("m4"))).await;
    assert_eq!(
        start.fold,
        Some(fold(6, 4, "second")),
        "claim: the latest fold comes with the claim"
    );
    assert_eq!(
        start.tail,
        entries(&["u3", "a3"]),
        "claim: the tail starts at the latest watermark"
    );
}

async fn releases_keep_the_entries(store: &impl SessionStore) {
    session_with_turn(store, "s1").await;
    let token = Uuid::new_v4();
    claimed(store, &claim("s1", token, Some("m2"))).await;
    assert_eq!(
        store.release(&lease("s1", token)).await.unwrap(),
        LeaseStatus::Held
    );
    let meta = store.meta(&owner(), "s1").await.unwrap().unwrap();
    assert!(!meta.turn_active, "release: the lease is gone");
    assert_eq!(meta.length, 2, "release: the entries stay");
    assert_eq!(
        meta.last_message_id.as_deref(),
        Some("s1-m1"),
        "release: an unrecorded message is not delivered"
    );

    let token = Uuid::new_v4();
    claimed(store, &claim("s1", token, Some("m3"))).await;
    store
        .checkpoint(&lease("s1", token), 2, &entries(&["u3", "a3-intent"]))
        .await
        .unwrap();
    store.release(&lease("s1", token)).await.unwrap();
    let meta = store.meta(&owner(), "s1").await.unwrap().unwrap();
    assert_eq!(
        meta.length, 4,
        "release: a checkpointed turn's entries stand for the next turn"
    );
    assert_eq!(meta.last_message_id.as_deref(), Some("m3"));
}

async fn cancels_reach_the_running_turn(store: &impl SessionStore) {
    session_with_turn(store, "s1").await;
    assert_eq!(
        store.request_cancel(&owner(), "s1", "m1").await.unwrap(),
        CancelOutcome::Idle
    );
    assert_eq!(
        store.request_cancel(&stranger(), "s1", "m1").await.unwrap(),
        CancelOutcome::NotFound
    );
    let token = Uuid::new_v4();
    claimed(store, &claim("s1", token, Some("m2"))).await;
    assert_eq!(
        store.request_cancel(&owner(), "s1", "m1").await.unwrap(),
        CancelOutcome::Idle,
        "cancel: a request for an earlier turn leaves the running one be"
    );
    assert_eq!(
        store.renew(&lease("s1", token), LEASE).await.unwrap(),
        LeaseStatus::Held
    );
    assert_eq!(
        store.request_cancel(&owner(), "s1", "m2").await.unwrap(),
        CancelOutcome::Requested
    );
    assert_eq!(
        store.renew(&lease("s1", token), LEASE).await.unwrap(),
        LeaseStatus::CancelRequested,
        "cancel: the running turn learns at its renewal"
    );
    store.release(&lease("s1", token)).await.unwrap();
    let next = Uuid::new_v4();
    claimed(store, &claim("s1", next, Some("m3"))).await;
    assert_eq!(
        store.renew(&lease("s1", next), LEASE).await.unwrap(),
        LeaseStatus::Held,
        "cancel: a request belongs to its turn, not the next"
    );
    assert_eq!(
        store.request_cancel(&owner(), "s1", "m2").await.unwrap(),
        CancelOutcome::Idle,
        "cancel: a late request for the previous turn never stops the next"
    );
    assert_eq!(
        store.renew(&lease("s1", next), LEASE).await.unwrap(),
        LeaseStatus::Held
    );
}

async fn parked_cards_are_fenced_and_cleared(store: &impl SessionStore) {
    let card = Interaction::question(
        "card-1",
        vec![
            Question::new("days", "改成几天？")
                .option(QuestionOption::new("三天").with_description("until \"Friday\""))
                .with_multi_select(true),
        ],
    );
    let parked = |store: &'static str| format!("park: {store}");
    let token = Uuid::new_v4();
    store
        .create(&new_session("s1", token, LEASE))
        .await
        .expect("create")
        .expect("a fresh id");
    let meta = || async { store.meta(&owner(), "s1").await.unwrap().unwrap() };
    assert_eq!(meta().await.parked, None, "{}", parked("no card at first"));
    assert_eq!(
        store.park(&lease("s1", token), Some(&card)).await.unwrap(),
        LeaseStatus::Held
    );
    assert_eq!(
        meta().await.parked,
        Some(card.clone()),
        "{}",
        parked("the card reads back while the turn runs")
    );
    assert_eq!(
        store
            .park(&lease("s1", Uuid::new_v4()), None)
            .await
            .unwrap(),
        LeaseStatus::Lost,
        "{}",
        parked("fenced on the token")
    );
    assert_eq!(
        meta().await.parked,
        Some(card.clone()),
        "{}",
        parked("a stale token changes nothing")
    );
    store.park(&lease("s1", token), None).await.unwrap();
    assert_eq!(meta().await.parked, None, "{}", parked("None clears it"));

    store.park(&lease("s1", token), Some(&card)).await.unwrap();
    store
        .complete(&lease("s1", token), &commit(0, &["u1"]))
        .await
        .unwrap();
    assert_eq!(
        meta().await.parked,
        None,
        "{}",
        parked("a commit clears it")
    );

    let next = Uuid::new_v4();
    claimed(store, &claim("s1", next, Some("s1-m2"))).await;
    store.park(&lease("s1", next), Some(&card)).await.unwrap();
    store.release(&lease("s1", next)).await.unwrap();
    assert_eq!(
        meta().await.parked,
        None,
        "{}",
        parked("a release clears it")
    );

    // A dead replica's card: its lease lapses, and the next claim starts without it.
    let dead = Uuid::new_v4();
    store
        .create(&new_session("s2", dead, SHORT_LEASE))
        .await
        .unwrap()
        .unwrap();
    store.park(&lease("s2", dead), Some(&card)).await.unwrap();
    tokio::time::sleep(SHORT_LEASE + Duration::from_millis(200)).await;
    let start = claimed(store, &claim("s2", Uuid::new_v4(), Some("s2-m2"))).await;
    assert_eq!(start.meta.parked, None, "{}", parked("a claim clears it"));
}

async fn a_release_leaves_no_conversation_that_never_began(store: &impl SessionStore) {
    let refused = Uuid::new_v4();
    store
        .create(&new_session("s1", refused, LEASE))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.release(&lease("s1", Uuid::new_v4())).await.unwrap(),
        LeaseStatus::Lost,
        "release: fenced on the token"
    );
    assert!(store.meta(&owner(), "s1").await.unwrap().is_some());
    assert_eq!(
        store.release(&lease("s1", refused)).await.unwrap(),
        LeaseStatus::Held
    );
    assert!(
        store.meta(&owner(), "s1").await.unwrap().is_none(),
        "release: a session in which nothing was recorded is removed"
    );
    assert!(store.list(&owner(), None, 10).await.unwrap().is_empty());
    assert_eq!(
        store.release(&lease("s1", refused)).await.unwrap(),
        LeaseStatus::Lost,
        "release: replayed, it finds the session gone"
    );

    // Its id is free again; once a turn recorded anything, a release keeps the session.
    let token = Uuid::new_v4();
    store
        .create(&new_session("s1", token, LEASE))
        .await
        .unwrap()
        .expect("the id is free");
    store
        .checkpoint(&lease("s1", token), 0, &entries(&["u1"]))
        .await
        .unwrap();
    store.release(&lease("s1", token)).await.unwrap();
    let meta = store.meta(&owner(), "s1").await.unwrap().unwrap();
    assert_eq!((meta.length, meta.turn_active), (1, false));
}

async fn reads_start_where_asked(store: &impl SessionStore) {
    session_with_turn(store, "s1").await;
    let token = Uuid::new_v4();
    claimed(store, &claim("s1", token, Some("m2"))).await;
    let mut turn = commit(2, &["u2", "a2"]);
    turn.folds = vec![fold(2, 2, "first")];
    store.complete(&lease("s1", token), &turn).await.unwrap();
    let read = store.read(&owner(), "s1", 2).await.unwrap().unwrap();
    assert_eq!(read.entries, entries(&["u2", "a2"]));
    assert_eq!(
        read.folds,
        [fold(2, 2, "first")],
        "read: a seam at `since` belongs to it"
    );
    let beyond = store.read(&owner(), "s1", 3).await.unwrap().unwrap();
    assert!(beyond.folds.is_empty());
    assert!(store.read(&stranger(), "s1", 0).await.unwrap().is_none());
}

async fn lists_page_and_search_per_owner(store: &impl SessionStore) {
    for id in ["s1", "s2", "s3"] {
        session_with_turn(store, id).await;
        // Distinct activity times.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let page = store.list(&owner(), None, 2).await.unwrap();
    let ids: Vec<&str> = page.iter().map(|summary| summary.id.as_str()).collect();
    assert_eq!(ids, ["s3", "s2"], "list: most recently active first");
    let last = page.last().unwrap();
    let cursor = SessionCursor {
        updated_at: last.updated_at,
        id: last.id.clone(),
    };
    let rest = store.list(&owner(), Some(&cursor), 10).await.unwrap();
    let ids: Vec<&str> = rest.iter().map(|summary| summary.id.as_str()).collect();
    assert_eq!(
        ids,
        ["s1"],
        "list: the cursor continues strictly after itself"
    );
    assert!(store.list(&stranger(), None, 10).await.unwrap().is_empty());

    let token = Uuid::new_v4();
    claimed(store, &claim("s1", token, Some("m2"))).await;
    let mut turn = commit(2, &[]);
    turn.folds = vec![fold(2, 2, "Renamed the Quarterly note")];
    store.complete(&lease("s1", token), &turn).await.unwrap();
    let hits = store.search(&owner(), "quarterly", 10).await.unwrap();
    assert_eq!(
        hits.len(),
        1,
        "search: the memo is searched, case-insensitively"
    );
    assert_eq!(hits[0].memo.as_deref(), Some("Renamed the Quarterly note"));
    let hits = store.search(&owner(), "TITLE OF S2", 10).await.unwrap();
    assert_eq!(hits.len(), 1, "search: the title is searched");

    let untitled = NewSession {
        title: None,
        ..new_session("untitled", Uuid::new_v4(), LEASE)
    };
    store.create(&untitled).await.unwrap().unwrap();
    let listed = store.list(&owner(), None, 1).await.unwrap();
    assert_eq!(
        (listed[0].id.as_str(), listed[0].title.as_deref()),
        ("untitled", None),
        "list: a session may have no title"
    );
    assert!(
        store
            .search(&stranger(), "title", 10)
            .await
            .unwrap()
            .is_empty()
    );
}

async fn deletes_respect_the_lease_and_the_owner(store: &impl SessionStore) {
    let token = Uuid::new_v4();
    store
        .create(&new_session("s1", token, LEASE))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.delete(&owner(), "s1").await.unwrap(),
        DeleteOutcome::Busy,
        "delete: never out from under a running turn"
    );
    store
        .checkpoint(&lease("s1", token), 0, &entries(&["u1"]))
        .await
        .unwrap();
    store.release(&lease("s1", token)).await.unwrap();
    assert_eq!(
        store.delete(&stranger(), "s1").await.unwrap(),
        DeleteOutcome::NotFound
    );
    assert_eq!(
        store.delete(&owner(), "s1").await.unwrap(),
        DeleteOutcome::Deleted
    );
    assert_eq!(
        store.delete(&owner(), "s1").await.unwrap(),
        DeleteOutcome::NotFound
    );
    assert!(store.meta(&owner(), "s1").await.unwrap().is_none());
}

/// A put that saved.
fn saved(outcome: PutOutcome) -> ProviderConfig {
    match outcome {
        PutOutcome::Saved(record) => *record,
        PutOutcome::Moved => panic!("expected the put to save"),
    }
}

fn provider_update(api_key: KeyUpdate, model: &str, base_url: &str) -> ProviderUpdate {
    ProviderUpdate {
        kind: "openai_compatible".to_owned(),
        label: String::new(),
        api_key,
        model: model.to_owned(),
        base_url: base_url.to_owned(),
        settings: ModelSettings::default(),
        offered: Vec::new(),
    }
}

/// Every [`ProviderStore`] contract.
pub async fn providers<S, F, Fut>(make: F)
where
    S: ProviderStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    let store = make().await;
    assert_eq!(
        store.state().await.unwrap(),
        None,
        "state: nothing saved yet"
    );
    let settings = ModelSettings {
        context_window: Some(64_000),
        ..ModelSettings::default()
    };
    let first = saved(
        store
            .put(
                "openai",
                &ProviderUpdate {
                    settings: settings.clone(),
                    ..provider_update(KeyUpdate::Set("sk-1".into()), "gpt-5.6", "")
                },
            )
            .await
            .unwrap(),
    );
    assert_eq!(first.api_key.expose(), "sk-1");
    assert_eq!(first.settings, settings, "put: the settings round-trip");
    let keep = || KeyUpdate::Keep {
        base_url: String::new(),
    };
    let kept = saved(
        store
            .put("openai", &provider_update(keep(), "gpt-6-sol", ""))
            .await
            .unwrap(),
    );
    assert_eq!(
        kept.api_key.expose(),
        "sk-1",
        "put: Keep keeps the key stored with its endpoint"
    );
    assert_eq!(kept.model, "gpt-6-sol");
    let named = ProviderUpdate {
        label: "Our vLLM".to_owned(),
        ..provider_update(keep(), "gpt-6-sol", "")
    };
    let named = saved(store.put("openai", &named).await.unwrap());
    assert_eq!(
        (named.id.as_str(), named.kind.as_str(), named.label.as_str()),
        ("openai", "openai_compatible", "Our vLLM"),
        "put: a provider is kept by its id, with its kind and its label"
    );
    for api_key in [keep(), KeyUpdate::Clear, KeyUpdate::Set("sk-x".into())] {
        let of_another_kind = ProviderUpdate {
            kind: "anthropic".to_owned(),
            ..provider_update(api_key, "", "")
        };
        assert_eq!(
            store.put("openai", &of_another_kind).await.unwrap(),
            PutOutcome::Moved,
            "put: a provider's kind never changes"
        );
    }
    assert_eq!(
        store.get("openai").await.unwrap(),
        Some(named),
        "put: an update of another kind changes nothing"
    );
    // Another save moved the provider meanwhile, with a key of its own: the key a save validated
    // for the old endpoint never lands on the new one, nor the new key on the old endpoint.
    let other = "https://other.example/v1";
    saved(
        store
            .put(
                "openai",
                &provider_update(KeyUpdate::Set("sk-other".into()), "gpt-6-sol", other),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        store
            .put("openai", &provider_update(keep(), "gpt-5.6", ""))
            .await
            .unwrap(),
        PutOutcome::Moved,
        "put: Keep refuses a key stored with another endpoint"
    );
    let record = store.get("openai").await.unwrap().unwrap();
    assert_eq!(
        (
            record.api_key.expose(),
            record.base_url.as_str(),
            record.model.as_str()
        ),
        ("sk-other", other, "gpt-6-sol"),
        "put: a refused Keep changes nothing"
    );
    assert_eq!(
        store
            .put("anthropic", &provider_update(keep(), "", ""))
            .await
            .unwrap(),
        PutOutcome::Moved,
        "put: Keep finds no key to keep where nothing is stored"
    );
    assert!(store.get("anthropic").await.unwrap().is_none());
    let cleared = saved(
        store
            .put("openai", &provider_update(KeyUpdate::Clear, "", ""))
            .await
            .unwrap(),
    );
    assert_eq!(cleared.api_key.expose(), "", "put: Clear clears the key");
    saved(
        store
            .put(
                "deepseek",
                &provider_update(KeyUpdate::Set("sk-2".into()), "", ""),
            )
            .await
            .unwrap(),
    );
    let listed: Vec<String> = store
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|provider| provider.id)
        .collect();
    assert_eq!(listed.len(), 2);

    assert!(
        store.offered().await.unwrap().is_empty(),
        "offered: nothing offered yet"
    );
    let offer = |provider: &str, model: &str, label: &str| OfferedModel {
        provider: provider.to_owned(),
        model: model.to_owned(),
        label: label.to_owned(),
        facts: ModelFacts {
            window: Some(128_000),
            ..ModelFacts::default()
        },
        measured_at: String::new(),
    };
    let offered = vec![
        offer("deepseek", "deepseek-v4-flash", "Fast"),
        offer("openai", "gpt-5.6", "GPT"),
        offer("deepseek", "deepseek-v4-pro", "Deep"),
    ];
    store.set_offered(&offered).await.unwrap();
    assert_eq!(
        store.offered().await.unwrap(),
        offered,
        "set_offered: the list round-trips in order, facts included"
    );
    let unknown = [offer("anthropic", "claude-fable-5-1", "Claude")];
    assert!(
        matches!(
            store.set_offered(&unknown).await,
            Err(StoreError::Permanent(_))
        ),
        "set_offered: an entry must name a stored provider"
    );
    let twice = [
        offer("openai", "gpt-5.6", "GPT"),
        offer("openai", "gpt-5.6", "GPT again"),
    ];
    assert!(
        matches!(
            store.set_offered(&twice).await,
            Err(StoreError::Permanent(_))
        ),
        "set_offered: a (provider, model) pair appears once"
    );
    assert_eq!(
        store.offered().await.unwrap(),
        offered,
        "set_offered: a refused list changes nothing"
    );

    // A save that measured the provider's offered models replaces their facts, recording where
    // they were measured — and only theirs.
    let moved_to = "https://deepseek.example";
    let flash = ModelFacts {
        window: Some(64_000),
        vision: Some(false),
        ..ModelFacts::default()
    };
    saved(
        store
            .put(
                "deepseek",
                &ProviderUpdate {
                    offered: vec![MeasuredModel {
                        model: "deepseek-v4-flash".to_owned(),
                        facts: flash.clone(),
                    }],
                    ..provider_update(KeyUpdate::Set("sk-2".into()), "", moved_to)
                },
            )
            .await
            .unwrap(),
    );
    let now = store.offered().await.unwrap();
    assert_eq!(
        (&now[0].facts, now[0].measured_at.as_str()),
        (&flash, moved_to),
        "put: a measured offered model takes the facts and where they were measured"
    );
    assert_eq!(
        now[1..],
        offered[1..],
        "put: offered models the save did not measure keep what they had"
    );

    let state = AssistantState {
        enabled: true,
        active_provider: Some("deepseek".to_owned()),
    };
    store.set_state(&state).await.unwrap();
    assert_eq!(store.state().await.unwrap(), Some(state));
    assert!(store.delete("deepseek").await.unwrap());
    assert!(!store.delete("deepseek").await.unwrap());
    assert_eq!(
        store.state().await.unwrap().unwrap().active_provider,
        None,
        "delete: the active pointer clears with its provider"
    );
    assert!(store.get("deepseek").await.unwrap().is_none());
    assert_eq!(
        store.offered().await.unwrap(),
        [offer("openai", "gpt-5.6", "GPT")],
        "delete: the provider's offered models go with it"
    );
    store.set_offered(&[]).await.unwrap();
    assert!(
        store.offered().await.unwrap().is_empty(),
        "set_offered: an empty list withdraws every offer"
    );

    adoptions_initialize_only_what_was_never_saved(&make().await).await;
}

async fn adoptions_initialize_only_what_was_never_saved(store: &impl ProviderStore) {
    let env = provider_update(KeyUpdate::Set("env-key".into()), "deepseek-v4-pro", "");
    let adopted = AssistantState {
        enabled: true,
        active_provider: Some("deepseek".to_owned()),
    };
    // A configuration an operator saved for the provider is kept; the state is initialized.
    saved(
        store
            .put(
                "deepseek",
                &provider_update(KeyUpdate::Set("operator-key".into()), "", ""),
            )
            .await
            .unwrap(),
    );
    assert_eq!(
        store.adopt("deepseek", &env, &adopted).await.unwrap(),
        Adoption::Adopted
    );
    assert_eq!(store.state().await.unwrap(), Some(adopted.clone()));
    assert_eq!(
        store
            .get("deepseek")
            .await
            .unwrap()
            .unwrap()
            .api_key
            .expose(),
        "operator-key",
        "adopt: a stored configuration stays"
    );
    // Once a state exists, an adoption — a slow replica's — writes nothing at all.
    let operator = AssistantState {
        enabled: false,
        active_provider: Some("deepseek".to_owned()),
    };
    store.set_state(&operator).await.unwrap();
    assert!(store.delete("deepseek").await.unwrap());
    assert_eq!(
        store.adopt("deepseek", &env, &adopted).await.unwrap(),
        Adoption::Declined(AssistantState {
            active_provider: None,
            ..operator
        }),
        "adopt: a stored state wins"
    );
    assert!(
        store.get("deepseek").await.unwrap().is_none(),
        "adopt: a declined adoption stores no configuration"
    );
}

/// Every [`MemoryStore`] contract.
pub async fn memories<S, F, Fut>(make: F)
where
    S: MemoryStore + 'static,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    let store = make().await;
    assert_eq!(store.policy().await.unwrap(), None);
    let policy = MemorySettings {
        global_cap: 2,
        ..MemorySettings::default()
    };
    store.put_policy(&policy).await.unwrap();
    assert_eq!(store.policy().await.unwrap(), Some(policy));

    let draft = |id: &str, scope: MemoryScope, key: Option<&str>| NewMemory {
        id: id.to_owned(),
        scope,
        scope_key: key.map(str::to_owned),
        kind: MemoryKind::Fact,
        content: format!("fact {id}"),
        source_session: None,
    };
    for id in ["p1", "p2"] {
        assert!(matches!(
            store
                .insert(&draft(id, MemoryScope::Global, None), 2)
                .await
                .unwrap(),
            InsertOutcome::Inserted(_)
        ));
    }
    assert_eq!(
        store
            .insert(&draft("p3", MemoryScope::Global, None), 2)
            .await
            .unwrap(),
        InsertOutcome::CapExceeded { count: 2, cap: 2 },
        "insert: the cap holds"
    );
    store
        .insert(&draft("w1", MemoryScope::Scoped, Some("ws-1")), 2)
        .await
        .unwrap();
    store
        .insert(&draft("w2", MemoryScope::Scoped, Some("ws-2")), 2)
        .await
        .unwrap();
    let ids = |records: Vec<crate::store::MemoryRecord>| {
        let mut ids: Vec<String> = records.into_iter().map(|record| record.id).collect();
        ids.sort();
        ids
    };
    assert_eq!(
        ids(store.for_turn(Some("ws-1")).await.unwrap()),
        ["p1", "p2", "w1"],
        "for_turn: the global bucket and the turn's scope"
    );
    assert_eq!(ids(store.for_turn(None).await.unwrap()), ["p1", "p2"]);

    let disabled = store
        .update("p1", MemoryKind::Lesson, "a lesson", true)
        .await
        .unwrap()
        .expect("update: the entry exists");
    assert!(disabled.disabled);
    assert_eq!(disabled.kind, MemoryKind::Lesson);
    assert_eq!(
        ids(store.for_turn(None).await.unwrap()),
        ["p2"],
        "for_turn: disabled entries are not injected"
    );
    assert!(
        matches!(
            store
                .insert(&draft("p3", MemoryScope::Global, None), 2)
                .await
                .unwrap(),
            InsertOutcome::Inserted(_)
        ),
        "insert: disabled entries do not count against the cap"
    );
    assert_eq!(
        ids(store.list(Some(MemoryScope::Global), None).await.unwrap()),
        ["p1", "p2", "p3"],
        "list: disabled entries are listed"
    );
    assert_eq!(ids(store.list(None, Some("ws-2")).await.unwrap()), ["w2"]);
    assert!(
        store
            .update("missing", MemoryKind::Fact, "x", false)
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.delete("p1").await.unwrap());
    assert!(!store.delete("p1").await.unwrap());
    assert!(store.get("p1").await.unwrap().is_none());

    // Concurrent inserts into one bucket never pass the cap together.
    let store = std::sync::Arc::new(make().await);
    let inserts: Vec<_> = (0..10)
        .map(|index| {
            let store = store.clone();
            tokio::spawn(async move {
                let entry = NewMemory {
                    id: format!("c{index}"),
                    scope: MemoryScope::Scoped,
                    scope_key: Some("race".to_owned()),
                    kind: MemoryKind::Fact,
                    content: format!("fact {index}"),
                    source_session: None,
                };
                store.insert(&entry, 3).await.unwrap()
            })
        })
        .collect();
    let mut inserted = 0;
    for insert in inserts {
        if matches!(insert.await.unwrap(), InsertOutcome::Inserted(_)) {
            inserted += 1;
        }
    }
    assert_eq!(inserted, 3, "insert: concurrent inserts respect the cap");
}

/// Every [`Relay`] contract a single process can observe: an answer is taken at most once.
pub async fn relay<R, F, Fut>(make: F)
where
    R: Relay,
    F: Fn() -> Fut,
    Fut: Future<Output = R>,
{
    let relay = make().await;
    let answer = RelayedAnswer {
        session_id: "s1".to_owned(),
        interaction_id: "i1".to_owned(),
        // The reason of a denial crosses the relay as it was said.
        answer: InteractionAnswer::Approval(Verdict::Denied {
            reason: Some("改成三天，\n\"then\" ask again".to_owned()),
        }),
    };
    relay.publish_answer(&answer).await.unwrap();
    assert!(
        relay
            .take_answers(&["other".to_owned()])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        relay.take_answers(&["i1".to_owned()]).await.unwrap(),
        [answer],
        "relay: a published answer is taken"
    );
    assert!(
        relay
            .take_answers(&["i1".to_owned()])
            .await
            .unwrap()
            .is_empty(),
        "relay: an answer is taken at most once"
    );
}
