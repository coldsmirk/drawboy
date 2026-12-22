//! The runtime end to end: turns over a real HTTP mock provider, on the in-memory stores.

mod common;

use std::time::Duration;

use drawboy::mock::{
    ScriptedResponse, completion, finish_chunk_with_usage, sse, start_mock, tool_call_parts,
};
use drawboy::{
    AbortReason, FinishReason, Frame, MemoryKind, RequestPurpose, StoredEntry, UiMessage,
};
use drawboy_host::store::{Lease, NewSession, SessionStore, TurnCommit};
use drawboy_host::{
    AnswerOutcome, CancelOutcome, CompactRequest, DeleteOutcome, MemoryDraft, Principal,
    SessionError, TurnRefusal,
};
use uuid::Uuid;

use common::{
    Deployment, alice, approve, converse, finish_of, message_of, reply, save_call, say, say_in,
    session_of, until_card,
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
        .create(&NewSession {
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
