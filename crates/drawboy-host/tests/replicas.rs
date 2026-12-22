//! Two replicas of one deployment: what lands on one reaches the turn that the other runs, over the
//! relay where it works and by the session's record where it does not.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use drawboy::mock::start_mock;
use drawboy::{AbortReason, FinishReason, Frame, InteractionAnswer, QuestionAnswer};
use drawboy_host::in_memory::InMemoryRelay;
use drawboy_host::store::{Published, Relay, RelayedAnswer, StoreError};
use drawboy_host::{
    AnswerError, AnswerOutcome, Assistant, CancelOutcome, LeaseConfig, Models, RelaySink,
};

use common::{Deployment, NotesHost, alice, approve, finish_of, reply, save_call, say, until_card};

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
                    InteractionAnswer::Question(QuestionAnswer::default())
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
    armed: Arc<AtomicBool>,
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
            Models::managed(deployment.providers.clone()).with_seed(config.clone()),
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
            Models::managed(deployment.providers.clone()).with_seed(config.clone()),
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
