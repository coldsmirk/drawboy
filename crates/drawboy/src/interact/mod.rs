//! Interactions: a turn parked on a human decision.
//!
//! Two decisions exist (PROTOCOL.md §5): an **approval** — a call waits for the user's verdict
//! before it runs (the turn engine parks it), a denial carrying the reason the user gave, where they
//! gave one — and a **question** — the model, or a host tool, asks clarifying questions on a card
//! ([`AskQuestion`], [`crate::ToolContext::ask`]). A park registers with the process-local
//! [`InteractionBroker`], announces itself with an `interaction_request` frame, and waits —
//! unbounded, because a human decision has no legitimate deadline; the escapes are an answer, the
//! client's stream going away, or the turn being cancelled. Answers arrive over REST on whichever
//! replica the load balancer picks; the host kit resolves them here or relays them to the replica
//! holding the park. A card is journaled whole before it is announced
//! ([`crate::TurnJournal::parked`]), so every replica judges an answer against the same card.

mod ask_question;
mod card;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::engine::TurnJournal;
use crate::frame::Frame;
use crate::sink::{FrameSink, TurnCancel};
use crate::transcript::InterruptReason;

pub use ask_question::AskQuestion;
use card::check_questions;
pub use card::{
    Answer, Interaction, InteractionAnswer, InvalidAnswer, Question, QuestionAnswer,
    QuestionOption, Verdict,
};

/// What resolving an answer found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// The parked interaction on this replica received the answer.
    Delivered,
    /// No interaction with that id is parked here for that session — it is parked on another
    /// replica, already resolved, or gone.
    NotHere,
    /// The interaction is parked here and this is no answer to it, for the reason given: it waits
    /// on.
    Refused(InvalidAnswer),
}

/// One interaction parked on this replica.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingInteraction {
    pub id: String,
    pub session_id: String,
}

struct Parked {
    session_id: String,
    interaction: Interaction,
    sender: oneshot::Sender<InteractionAnswer>,
}

/// The process-local registry of parked interactions.
#[derive(Default)]
pub struct InteractionBroker {
    parked: Mutex<HashMap<String, Parked>>,
}

impl InteractionBroker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Hand `answer` to the interaction `id` parked for `session_id`, where it answers that card
    /// ([`Interaction::check_answer`]). An interaction parked for a different session reads as
    /// [`Resolution::NotHere`] — an id is not a capability.
    pub fn resolve(&self, session_id: &str, id: &str, answer: InteractionAnswer) -> Resolution {
        let mut parked = self.parked.lock().expect("interaction broker poisoned");
        let Some(entry) = parked
            .get(id)
            .filter(|entry| entry.session_id == session_id)
        else {
            return Resolution::NotHere;
        };
        if let Err(problem) = entry.interaction.check_answer(&answer) {
            return Resolution::Refused(problem);
        }
        let entry = parked.remove(id).expect("entry checked above");
        match entry.sender.send(answer) {
            Ok(()) => Resolution::Delivered,
            // The waiter is being torn down right now; the answer arrived too late.
            Err(_) => Resolution::NotHere,
        }
    }

    /// Every interaction parked here — what a relay listener rescans for after reconnecting.
    pub fn pending(&self) -> Vec<PendingInteraction> {
        self.parked
            .lock()
            .expect("interaction broker poisoned")
            .iter()
            .map(|(id, entry)| PendingInteraction {
                id: id.clone(),
                session_id: entry.session_id.clone(),
            })
            .collect()
    }

    fn register(
        &self,
        session_id: &str,
        interaction: &Interaction,
    ) -> oneshot::Receiver<InteractionAnswer> {
        let (sender, receiver) = oneshot::channel();
        self.parked
            .lock()
            .expect("interaction broker poisoned")
            .insert(
                interaction.id().to_owned(),
                Parked {
                    session_id: session_id.to_owned(),
                    interaction: interaction.clone(),
                    sender,
                },
            );
        receiver
    }

    fn withdraw(&self, id: &str) {
        self.parked
            .lock()
            .expect("interaction broker poisoned")
            .remove(id);
    }
}

/// Withdraws a registration on drop — the single owner of broker cleanup for one park, whatever
/// ends it (an answer, a disconnect, the whole call future being dropped).
struct Registration<'a> {
    broker: &'a InteractionBroker,
    id: &'a str,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.broker.withdraw(self.id);
    }
}

/// What one tool call has asked of the user: its cards with their answers, and the time it spent
/// parked. The engine records the cards with the call's result, and extends the call's runtime
/// budget by the time — a human decision has no deadline, so charging the wait against the tool
/// would abort slow approvals, and record a false "may have executed" verdict for a tool whose
/// approval never came.
#[derive(Clone, Debug, Default)]
pub(crate) struct CallParks {
    state: Arc<Mutex<ParksState>>,
    /// Held by the card that waits: a call shows its cards one at a time, as a turn journals them.
    turn: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Debug, Default)]
struct ParksState {
    interactions: Vec<Interaction>,
    total: Duration,
    since: Option<Instant>,
}

impl CallParks {
    fn state(&self) -> std::sync::MutexGuard<'_, ParksState> {
        self.state.lock().expect("call parks poisoned")
    }

    /// The cards the call showed the user so far, in order.
    pub(crate) fn interactions(&self) -> Vec<Interaction> {
        self.state().interactions.clone()
    }

    /// Parked time so far, including a park in progress.
    pub(crate) fn parked(&self) -> Duration {
        let state = self.state();
        state.total + state.since.map(|since| since.elapsed()).unwrap_or_default()
    }

    /// Whether a park is in progress.
    pub(crate) fn parking(&self) -> bool {
        self.state().since.is_some()
    }

    /// `interaction` was announced: the wait begins.
    fn begin(&self, interaction: Interaction) -> ParkSpan<'_> {
        let mut state = self.state();
        state.interactions.push(interaction);
        state.since = Some(Instant::now());
        drop(state);
        ParkSpan(self)
    }

    /// The latest card has its answer.
    fn answered(&self, answer: &InteractionAnswer) {
        let mut state = self.state();
        if let Some(card) = state.interactions.pop() {
            state.interactions.push(card.with_answer(answer.clone()));
        }
    }
}

/// A park in progress; adds its time to the call's on drop.
struct ParkSpan<'a>(&'a CallParks);

impl Drop for ParkSpan<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        if let Some(since) = state.since.take() {
            state.total += since.elapsed();
        }
    }
}

/// Why asking the user got no answer.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InteractionError {
    #[error("the user's client disconnected before answering")]
    ClientGone,
    #[error("the turn ended before the user answered")]
    TurnEnded(InterruptReason),
    /// The questions cannot stand on a card: an answer could not say which one it answers.
    #[error("the questions cannot be asked: {0}")]
    InvalidQuestions(String),
    /// The call runs outside a conversation ([`crate::ToolContext::detached`]).
    #[error("there is nobody to ask: the call runs outside a conversation")]
    NobodyToAsk,
}

/// Everything one park needs from its turn and its call.
pub(crate) struct ParkSite<'a> {
    pub(crate) broker: &'a InteractionBroker,
    pub(crate) journal: &'a dyn TurnJournal,
    pub(crate) frames: &'a FrameSink,
    pub(crate) cancel: &'a TurnCancel,
    pub(crate) parks: &'a CallParks,
    pub(crate) session_id: &'a str,
    pub(crate) tool_call_id: &'a str,
    /// The tool's name.
    pub(crate) name: &'a str,
}

/// Ask the user whether a call may run with `input`.
pub(crate) async fn ask_approval(
    site: ParkSite<'_>,
    input: Value,
) -> Result<Verdict, InteractionError> {
    match park(site, Interaction::approval(mint_id(), input)).await? {
        InteractionAnswer::Approval(verdict) => Ok(verdict),
        InteractionAnswer::Question(_) => {
            unreachable!("the broker delivers only an answer that fits its card")
        }
    }
}

/// Ask the user `questions`, one answer each, where the call has a turn to ask them from. No
/// questions need no card.
pub(crate) async fn ask(
    site: Option<ParkSite<'_>>,
    questions: Vec<Question>,
) -> Result<Vec<Answer>, InteractionError> {
    if questions.is_empty() {
        return Ok(Vec::new());
    }
    check_questions(&questions).map_err(InteractionError::InvalidQuestions)?;
    let site = site.ok_or(InteractionError::NobodyToAsk)?;
    match park(site, Interaction::question(mint_id(), questions)).await? {
        InteractionAnswer::Question(given) => Ok(given.answers),
        InteractionAnswer::Approval(_) => {
            unreachable!("the broker delivers only an answer that fits its card")
        }
    }
}

fn mint_id() -> String {
    Uuid::new_v4().to_string()
}

/// Park until the user answers: register, journal the card, announce it, wait (uncharged against
/// the call's budget), and announce the resolution. The broker registration is withdrawn on every
/// exit, and the journal told the card no longer waits.
async fn park(
    site: ParkSite<'_>,
    interaction: Interaction,
) -> Result<InteractionAnswer, InteractionError> {
    let _turn = site.parks.turn.lock().await;
    if let Some(reason) = site.cancel.reason() {
        return Err(InteractionError::TurnEnded(reason.into()));
    }
    let receiver = site.broker.register(site.session_id, &interaction);
    let _registration = Registration {
        broker: site.broker,
        id: interaction.id(),
    };
    // Recorded before it is announced: an answer may land on any replica, and each one judges it
    // against this record.
    if let Some(reason) = site.journal.parked(Some(&interaction)).await.refusal() {
        return Err(InteractionError::TurnEnded(reason));
    }
    let answered = async {
        site.frames
            .send(Frame::InteractionRequest {
                tool_call_id: site.tool_call_id.to_owned(),
                name: site.name.to_owned(),
                interaction: interaction.clone(),
            })
            .await
            .map_err(|_| InteractionError::ClientGone)?;
        let _span = site.parks.begin(interaction.clone());
        tokio::select! {
            answer = receiver => answer.map_err(|_| InteractionError::ClientGone),
            () = site.frames.closed() => Err(InteractionError::ClientGone),
            () = site.cancel.cancelled() => {
                let reason = site.cancel.reason().map_or(InterruptReason::Cancelled, InterruptReason::from);
                Err(InteractionError::TurnEnded(reason))
            }
        }
    }
    .await;
    if let Ok(answer) = &answered {
        site.parks.answered(answer);
    }
    // Whatever ended the wait, the card waits no longer. Best-effort: the turn's end clears the
    // record too.
    let _ = site.journal.parked(None).await;
    let answer = answered?;
    // Best-effort: a gone client has no card to clear.
    let _ = site
        .frames
        .send(Frame::InteractionResolved {
            tool_call_id: site.tool_call_id.to_owned(),
            interaction_id: interaction.id().to_owned(),
            answer: answer.clone(),
        })
        .await;
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use serde_json::json;

    use super::*;

    fn denied() -> InteractionAnswer {
        InteractionAnswer::Approval(Verdict::Denied { reason: None })
    }

    fn approved() -> InteractionAnswer {
        InteractionAnswer::Approval(Verdict::Approved)
    }

    #[test]
    fn the_broker_takes_an_answer_that_fits_a_card_of_its_session() {
        let broker = InteractionBroker::new();
        let mut receiver = broker.register("s1", &Interaction::approval("i1", json!({})));
        assert_eq!(broker.resolve("s2", "i1", approved()), Resolution::NotHere);
        // A wrong answer leaves the card waiting.
        let answers = InteractionAnswer::Question(QuestionAnswer::default());
        assert!(matches!(
            broker.resolve("s1", "i1", answers),
            Resolution::Refused(_)
        ));
        assert_eq!(broker.pending().len(), 1);
        assert_eq!(broker.resolve("s1", "i1", denied()), Resolution::Delivered);
        assert_eq!(receiver.try_recv().unwrap(), denied());
        assert_eq!(broker.resolve("s1", "i1", approved()), Resolution::NotHere);
        assert!(broker.pending().is_empty());
    }

    /// A journal recording what the park told it, and when (relative to the card's frame).
    #[derive(Default)]
    struct Parks {
        writes: Mutex<Vec<Option<Interaction>>>,
        refuse: Option<crate::JournalOutcome>,
    }

    #[async_trait]
    impl crate::TurnJournal for Parks {
        async fn checkpoint(&self, _entries: &[crate::Entry]) -> crate::JournalOutcome {
            crate::JournalOutcome::Recorded
        }

        async fn renew_lease(&self) -> crate::JournalOutcome {
            crate::JournalOutcome::Recorded
        }

        async fn parked(&self, interaction: Option<&Interaction>) -> crate::JournalOutcome {
            self.writes.lock().unwrap().push(interaction.cloned());
            self.refuse.unwrap_or(crate::JournalOutcome::Recorded)
        }
    }

    /// One call's side of a turn, and its client.
    struct Call {
        broker: InteractionBroker,
        journal: Parks,
        frames: FrameSink,
        cancel: TurnCancel,
        parks: CallParks,
    }

    fn call() -> (Call, tokio::sync::mpsc::Receiver<Frame>) {
        let (sender, receiver) = tokio::sync::mpsc::channel(8);
        let call = Call {
            broker: InteractionBroker::new(),
            journal: Parks::default(),
            frames: FrameSink::new(sender, Duration::from_secs(5)),
            cancel: TurnCancel::new(),
            parks: CallParks::default(),
        };
        (call, receiver)
    }

    impl Call {
        fn site(&self) -> ParkSite<'_> {
            ParkSite {
                broker: &self.broker,
                journal: &self.journal,
                frames: &self.frames,
                cancel: &self.cancel,
                parks: &self.parks,
                session_id: "s1",
                tool_call_id: "call_1",
                name: "save_note",
            }
        }
    }

    async fn card(receiver: &mut tokio::sync::mpsc::Receiver<Frame>) -> Interaction {
        let Some(Frame::InteractionRequest {
            tool_call_id,
            interaction,
            ..
        }) = receiver.recv().await
        else {
            panic!("expected an interaction request");
        };
        assert_eq!(tool_call_id, "call_1");
        interaction
    }

    #[tokio::test]
    async fn a_park_is_answered_and_withdrawn_and_its_time_is_accounted() {
        let (call, mut receiver) = call();
        let answer = async {
            let card = card(&mut receiver).await;
            // The card was journaled whole before it was announced.
            assert_eq!(*call.journal.writes.lock().unwrap(), [Some(card.clone())]);
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert!(call.parks.parking());
            assert_eq!(call.parks.interactions(), std::slice::from_ref(&card));
            assert_eq!(
                call.broker.resolve("s1", card.id(), approved()),
                Resolution::Delivered
            );
            card
        };
        let (verdict, card) =
            tokio::join!(ask_approval(call.site(), json!({"title": "x"})), answer);
        assert_eq!(verdict, Ok(Verdict::Approved));
        assert_eq!(
            receiver.recv().await,
            Some(Frame::InteractionResolved {
                tool_call_id: "call_1".into(),
                interaction_id: card.id().into(),
                answer: approved(),
            })
        );
        assert!(call.broker.pending().is_empty());
        assert!(!call.parks.parking());
        assert_eq!(call.parks.interactions(), [card.with_answer(approved())]);
        assert!(call.parks.parked() >= Duration::from_millis(25));
        // And cleared once answered.
        assert_eq!(call.journal.writes.lock().unwrap().last(), Some(&None));
    }

    #[tokio::test]
    async fn a_call_shows_its_cards_one_at_a_time() {
        let (call, mut receiver) = call();
        let asked = |id: &str| ask(Some(call.site()), vec![Question::new(id, "Which?")]);
        let answers = async {
            for _ in 0..2 {
                let card = card(&mut receiver).await;
                assert_eq!(call.broker.pending().len(), 1);
                let Interaction::Question { id, questions, .. } = &card else {
                    panic!("expected questions");
                };
                let answer = Answer::new(questions[0].id()).with_text(questions[0].id());
                let given = InteractionAnswer::Question(QuestionAnswer {
                    answers: vec![answer],
                });
                assert_eq!(call.broker.resolve("s1", id, given), Resolution::Delivered);
                assert!(matches!(
                    receiver.recv().await,
                    Some(Frame::InteractionResolved { .. })
                ));
            }
        };
        let (first, second, ()) = tokio::join!(asked("a"), asked("b"), answers);
        assert_eq!(first, Ok(vec![Answer::new("a").with_text("a")]));
        assert_eq!(second, Ok(vec![Answer::new("b").with_text("b")]));
    }

    #[tokio::test]
    async fn questions_that_cannot_be_answered_are_never_shown() {
        let (call, mut receiver) = call();
        assert_eq!(ask(Some(call.site()), vec![]).await, Ok(vec![]));
        let twice = vec![Question::new("a", "Which?"), Question::new("a", "Why?")];
        assert!(matches!(
            ask(Some(call.site()), twice).await,
            Err(InteractionError::InvalidQuestions(_))
        ));
        assert!(receiver.try_recv().is_err(), "no card was announced");
    }

    #[tokio::test]
    async fn a_card_the_journal_cannot_record_is_never_announced() {
        let (mut call, mut receiver) = call();
        call.journal.refuse = Some(crate::JournalOutcome::Unavailable);
        assert_eq!(
            ask_approval(call.site(), json!({})).await,
            Err(InteractionError::TurnEnded(
                InterruptReason::AuditUnavailable
            ))
        );
        assert!(receiver.try_recv().is_err(), "no card was announced");
        assert!(call.broker.pending().is_empty());
        assert!(call.parks.interactions().is_empty());
    }

    #[tokio::test]
    async fn a_park_ends_on_disconnect_or_cancellation_and_withdraws() {
        let (call, mut receiver) = self::call();
        let cancel = async {
            card(&mut receiver).await;
            call.cancel.cancel(crate::sink::CancelReason::Cancelled);
        };
        let (verdict, ()) = tokio::join!(ask_approval(call.site(), json!({})), cancel);
        assert_eq!(
            verdict,
            Err(InteractionError::TurnEnded(InterruptReason::Cancelled))
        );
        assert!(call.broker.pending().is_empty());
        // The card was shown, and never answered.
        assert!(matches!(
            call.parks.interactions().as_slice(),
            [Interaction::Approval { answer: None, .. }]
        ));

        let (call, receiver) = self::call();
        drop(receiver);
        assert_eq!(
            ask_approval(call.site(), json!({})).await,
            Err(InteractionError::ClientGone)
        );
        assert!(call.broker.pending().is_empty());
    }
}
