//! Interactions: a turn parked on a human decision.
//!
//! Two decisions exist (PROTOCOL.md §5): an **approval** — a tool registered as needing approval
//! waits for the user's verdict before it runs (the turn engine parks it), a denial carrying what
//! the user said instead of approving, where they said it — and a **question** —
//! the model, or a host tool, asks clarifying questions on a card ([`AskQuestion`],
//! [`crate::ToolContext::ask`]). A park registers with the process-local [`InteractionBroker`],
//! announces itself with an `interaction_request` frame, and waits — unbounded, because a human
//! decision has no legitimate deadline; the escapes are an answer, the client's stream going
//! away, or the turn being cancelled. Answers arrive over REST on whichever replica the load
//! balancer picks; the host kit resolves them here or relays them to the replica holding the park.
//! A card is journaled before it is announced ([`crate::TurnJournal::parked`]), so every replica
//! checks an answer against the same record.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::engine::TurnJournal;
use crate::frame::{Frame, InteractionKind};
use crate::sink::{FrameSink, TurnCancel};
use crate::tool::{Tool, ToolContext, ToolEffect};
use crate::transcript::InterruptReason;

/// One clarifying question (PROTOCOL.md §5.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub question: String,
    /// Concrete candidate answers; empty for free text only (the card always adds a free-text
    /// choice of its own).
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The user's answer to one question.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub question: String,
    pub selected: Vec<String>,
}

/// A user's answer to a parked interaction, as the answer endpoint received it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InteractionAnswer {
    Approval(Verdict),
    Question { answers: Vec<Answer> },
}

/// The user's verdict on an approval card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Approved,
    /// The call never runs. `words` is what the user said instead of approving, verbatim (never
    /// blank): the model reads it with the denial, in the same turn.
    Denied {
        words: Option<String>,
    },
}

impl InteractionAnswer {
    pub fn kind(&self) -> InteractionKind {
        match self {
            InteractionAnswer::Approval(_) => InteractionKind::Approval,
            InteractionAnswer::Question { .. } => InteractionKind::Question,
        }
    }

    /// The answer's wire form — exactly what [`Self::parse`] accepts.
    pub fn to_value(&self) -> Value {
        match self {
            InteractionAnswer::Approval(Verdict::Approved) => json!({ "approved": true }),
            InteractionAnswer::Approval(Verdict::Denied { words: None }) => {
                json!({ "approved": false })
            }
            InteractionAnswer::Approval(Verdict::Denied { words: Some(words) }) => {
                json!({ "approved": false, "words": words })
            }
            InteractionAnswer::Question { answers } => json!({ "answers": answers }),
        }
    }

    /// Parse an answer body strictly: exactly `{"approved": true}`, `{"approved": false}` with or
    /// without `"words": <string>`, or `{"answers": [{"question": <string>, "selected":
    /// [<string>…]}…]}`. Anything else is refused (a stringly `"true"` must never be read as a
    /// denial, nor a typo as an answer, nor words beside an approval as a condition on it).
    pub fn parse(body: &Value) -> Result<Self, String> {
        let Some(object) = body.as_object() else {
            return Err("the answer must be a JSON object".into());
        };
        let field = |name: &str| object.get(name);
        match (
            object.len(),
            field("approved"),
            field("words"),
            field("answers"),
        ) {
            (1, Some(Value::Bool(true)), None, None) => {
                Ok(InteractionAnswer::Approval(Verdict::Approved))
            }
            (1, Some(Value::Bool(false)), None, None) => {
                Ok(InteractionAnswer::Approval(Verdict::Denied { words: None }))
            }
            (2, Some(Value::Bool(false)), Some(Value::String(words)), None)
                if !words.trim().is_empty() =>
            {
                Ok(InteractionAnswer::Approval(Verdict::Denied {
                    words: Some(words.clone()),
                }))
            }
            (2, Some(Value::Bool(true)), Some(_), None) => {
                Err("'words' go with a denial, never with an approval".into())
            }
            (2, Some(Value::Bool(false)), Some(_), None) => {
                Err("'words' must be a string that is not blank".into())
            }
            (1, Some(_), None, None) => Err("'approved' must be a boolean".into()),
            (1, None, None, Some(answers)) => {
                serde_json::from_value::<Vec<Answer>>(answers.clone())
                    .map(|answers| InteractionAnswer::Question { answers })
                    .map_err(|error| format!("'answers' is malformed: {error}"))
            }
            _ => Err(
                "the answer must be exactly {\"approved\": bool} — a denial may add \
                      \"words\" — or {\"answers\": [...]}"
                    .into(),
            ),
        }
    }
}

/// What resolving an answer found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// The parked interaction on this replica received the answer.
    Delivered,
    /// No interaction with that id is parked here for that session — it is parked on another
    /// replica, already resolved, or gone.
    NotHere,
    /// The interaction is parked here, but the answer is for the other kind of card.
    KindMismatch,
}

/// The card a turn waits on, as its journal records it: what an answer is checked against on
/// whichever replica it lands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParkedInteraction {
    pub id: String,
    pub kind: InteractionKind,
}

/// One interaction parked on this replica.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingInteraction {
    pub id: String,
    pub session_id: String,
    pub kind: InteractionKind,
}

struct Parked {
    session_id: String,
    kind: InteractionKind,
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

    /// Hand `answer` to the interaction `id` parked for `session_id`. An interaction parked for a
    /// different session reads as [`Resolution::NotHere`] — an id is not a capability.
    pub fn resolve(&self, session_id: &str, id: &str, answer: InteractionAnswer) -> Resolution {
        let mut parked = self.parked.lock().expect("interaction broker poisoned");
        let Some(entry) = parked.get(id) else {
            return Resolution::NotHere;
        };
        if entry.session_id != session_id {
            return Resolution::NotHere;
        }
        if entry.kind != answer.kind() {
            return Resolution::KindMismatch;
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
                kind: entry.kind,
            })
            .collect()
    }

    fn register(
        &self,
        session_id: &str,
        kind: InteractionKind,
    ) -> (String, oneshot::Receiver<InteractionAnswer>) {
        let (sender, receiver) = oneshot::channel();
        let id = Uuid::new_v4().to_string();
        self.parked
            .lock()
            .expect("interaction broker poisoned")
            .insert(
                id.clone(),
                Parked {
                    session_id: session_id.to_owned(),
                    kind,
                    sender,
                },
            );
        (id, receiver)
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
    id: String,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.broker.withdraw(&self.id);
    }
}

/// What one tool call has asked of the user: the time it spent parked, and the kind of its first
/// card. The engine extends the call's runtime budget by the time — a human decision has no
/// deadline, so charging the wait against the tool would abort slow approvals, and record a false
/// "may have executed" verdict for a tool whose approval never came — and records the kind with
/// the call's result.
#[derive(Clone, Debug, Default)]
pub(crate) struct CallParks(Arc<Mutex<ParksState>>);

#[derive(Debug, Default)]
struct ParksState {
    asked: Option<InteractionKind>,
    total: Duration,
    since: Option<Instant>,
}

impl CallParks {
    /// The kind of the first card the call showed the user; `None` while it asked nothing.
    pub(crate) fn asked(&self) -> Option<InteractionKind> {
        self.0.lock().expect("call parks poisoned").asked
    }

    /// Parked time so far, including a park in progress.
    pub(crate) fn parked(&self) -> Duration {
        let state = self.0.lock().expect("call parks poisoned");
        state.total + state.since.map(|since| since.elapsed()).unwrap_or_default()
    }

    /// Whether a park is in progress.
    pub(crate) fn parking(&self) -> bool {
        self.0.lock().expect("call parks poisoned").since.is_some()
    }

    /// A card of `kind` was announced: the wait begins.
    fn begin(&self, kind: InteractionKind) -> ParkSpan {
        let mut state = self.0.lock().expect("call parks poisoned");
        state.asked.get_or_insert(kind);
        state.since = Some(Instant::now());
        drop(state);
        ParkSpan(self.clone())
    }
}

/// A park in progress; adds its time to the call's on drop.
struct ParkSpan(CallParks);

impl Drop for ParkSpan {
    fn drop(&mut self) {
        let mut state = (self.0).0.lock().expect("call parks poisoned");
        if let Some(since) = state.since.take() {
            state.total += since.elapsed();
        }
    }
}

/// Why a park ended without an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InteractionError {
    #[error("the user's client disconnected before answering")]
    ClientGone,
    #[error("the turn ended before the user answered")]
    TurnEnded(InterruptReason),
}

/// Everything one park needs from its turn.
pub(crate) struct ParkSite<'a> {
    pub(crate) broker: &'a InteractionBroker,
    pub(crate) journal: &'a dyn TurnJournal,
    pub(crate) frames: &'a FrameSink,
    pub(crate) cancel: &'a TurnCancel,
    pub(crate) parks: &'a CallParks,
    pub(crate) session_id: &'a str,
    pub(crate) tool_call_id: &'a str,
}

/// Park until the user answers: register, journal the card, announce it, wait (uncharged against
/// the call's budget), and announce the resolution. The broker registration is withdrawn on every
/// exit, and the journal told the card no longer waits.
pub(crate) async fn park(
    site: ParkSite<'_>,
    kind: InteractionKind,
    name: &str,
    payload: Value,
) -> Result<InteractionAnswer, InteractionError> {
    let (id, receiver) = site.broker.register(site.session_id, kind);
    let _registration = Registration {
        broker: site.broker,
        id: id.clone(),
    };
    // Recorded before it is announced: an answer may land on any replica, and each one checks it
    // against this record.
    let parked = ParkedInteraction {
        id: id.clone(),
        kind,
    };
    if let Some(reason) = site.journal.parked(Some(&parked)).await.refusal() {
        return Err(InteractionError::TurnEnded(reason));
    }
    let answered = async {
        site.frames
            .send(Frame::InteractionRequest {
                id: id.clone(),
                tool_call_id: site.tool_call_id.to_owned(),
                kind,
                name: name.to_owned(),
                payload,
            })
            .await
            .map_err(|_| InteractionError::ClientGone)?;
        let _span = site.parks.begin(kind);
        tokio::select! {
            answer = receiver => answer.map_err(|_| InteractionError::ClientGone),
            _ = site.frames.closed() => Err(InteractionError::ClientGone),
            _ = site.cancel.cancelled() => {
                let reason = site.cancel.reason().map(InterruptReason::from).unwrap_or(InterruptReason::Cancelled);
                Err(InteractionError::TurnEnded(reason))
            }
        }
    }
    .await;
    // Whatever ended the wait, the card waits no longer. Best-effort: the turn's end clears the
    // record too.
    let _ = site.journal.parked(None).await;
    let answer = answered?;
    // Best-effort: a gone client has no card to clear.
    let _ = site
        .frames
        .send(Frame::InteractionResolved {
            id,
            tool_call_id: site.tool_call_id.to_owned(),
        })
        .await;
    Ok(answer)
}

/// The `ask_question` tool: clarifying questions on an interactive card. The answers come back as
/// the tool's output, so the model reads them exactly where it asked.
pub struct AskQuestion;

impl AskQuestion {
    pub const NAME: &'static str = "ask_question";
}

#[async_trait]
impl Tool for AskQuestion {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn description(&self) -> &str {
        "Ask the user one or more clarifying questions on an interactive card and wait for the \
         answers. Use it when a decision materially forks the work and guessing wrong would be \
         costly — not for questions you can answer with your read tools, and not for rhetorical \
         confirmation. Provide concrete options taken from real data where possible; the card \
         always adds a free-text choice on its own, so never add a catch-all option like \
         'other'."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "description": "All questions for this round, shown together on one card.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question": {
                                "type": "string",
                                "minLength": 1,
                                "description": "Question text (in the user's language), shown to the user verbatim.",
                            },
                            "options": {
                                "type": "array",
                                "description": "Concrete candidate answers; omit or [] for free-text only (a free-text choice is always added by the card).",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": { "type": "string", "minLength": 1, "description": "Option text shown to the user." },
                                        "description": { "type": "string", "description": "Optional secondary note shown under the label." },
                                    },
                                    "required": ["label"],
                                    "additionalProperties": false,
                                },
                            },
                            "multi_select": {
                                "type": "boolean",
                                "default": false,
                                "description": "true lets the user pick multiple options; false means single choice.",
                            },
                        },
                        "required": ["question"],
                        "additionalProperties": false,
                    },
                },
            },
            "required": ["questions"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    /// The shapes models habitually emit instead of the schema's: `multiSelect`, options as bare
    /// strings, and whitespace around labels. All lossless.
    fn prepare_arguments(&self, mut input: Value) -> Value {
        let Some(questions) = input.get_mut("questions").and_then(Value::as_array_mut) else {
            return input;
        };
        for question in questions.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(multi) = question.remove("multiSelect") {
                question.entry("multi_select").or_insert(multi);
            }
            if let Some(Value::String(text)) = question.get_mut("question") {
                *text = text.trim().to_owned();
            }
            if let Some(options) = question.get_mut("options").and_then(Value::as_array_mut) {
                for option in options.iter_mut() {
                    match option {
                        Value::String(label) => *option = json!({ "label": label.trim() }),
                        Value::Object(fields) => {
                            if let Some(Value::String(label)) = fields.get_mut("label") {
                                *label = label.trim().to_owned();
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        input
    }

    async fn call(&self, input: Value, context: &ToolContext) -> Value {
        // The engine validated the input against the schema before calling.
        let questions: Vec<Question> = match serde_json::from_value(input["questions"].clone()) {
            Ok(questions) => questions,
            Err(error) => return json!({ "error": format!("invalid questions: {error}") }),
        };
        match context.ask(questions).await {
            Ok(answers) => json!({ "answers": answers }),
            Err(error) => json!({ "error": error.to_string() }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_parse_strictly() {
        assert_eq!(
            InteractionAnswer::parse(&json!({"approved": true})),
            Ok(InteractionAnswer::Approval(Verdict::Approved))
        );
        assert!(InteractionAnswer::parse(&json!({"approved": "true"})).is_err());
        assert!(InteractionAnswer::parse(&json!({"approved": true, "extra": 1})).is_err());
        // Words go with a denial alone, and say something.
        assert_eq!(
            InteractionAnswer::parse(&json!({"approved": false, "words": "say 三天"})),
            Ok(InteractionAnswer::Approval(Verdict::Denied {
                words: Some("say 三天".into())
            }))
        );
        for refused in [
            json!({"approved": true, "words": "but faster"}),
            json!({"approved": false, "words": "  "}),
            json!({"approved": false, "words": 7}),
            json!({"approved": false, "words": "no", "extra": 1}),
            json!({"words": "no"}),
        ] {
            assert!(InteractionAnswer::parse(&refused).is_err(), "{refused}");
        }
        assert!(InteractionAnswer::parse(&json!([])).is_err());
        assert_eq!(
            InteractionAnswer::parse(
                &json!({"answers": [{"question": "Which?", "selected": ["erp"]}]})
            ),
            Ok(InteractionAnswer::Question {
                answers: vec![Answer {
                    question: "Which?".into(),
                    selected: vec!["erp".into()],
                }],
            })
        );
        assert!(InteractionAnswer::parse(&json!({"answers": [{"question": "Which?"}]})).is_err());
        for answer in [
            InteractionAnswer::Approval(Verdict::Approved),
            InteractionAnswer::Approval(Verdict::Denied { words: None }),
            InteractionAnswer::Approval(Verdict::Denied {
                words: Some("not that one".into()),
            }),
            InteractionAnswer::Question {
                answers: vec![Answer {
                    question: "Which?".into(),
                    selected: vec!["erp".into()],
                }],
            },
        ] {
            assert_eq!(InteractionAnswer::parse(&answer.to_value()), Ok(answer));
        }
    }

    #[test]
    fn the_broker_scopes_ids_to_their_session_and_kind() {
        let broker = InteractionBroker::new();
        let (id, mut receiver) = broker.register("s1", InteractionKind::Approval);
        assert_eq!(
            broker.resolve("s2", &id, InteractionAnswer::Approval(Verdict::Approved)),
            Resolution::NotHere
        );
        assert_eq!(
            broker.resolve("s1", &id, InteractionAnswer::Question { answers: vec![] }),
            Resolution::KindMismatch
        );
        assert_eq!(broker.pending().len(), 1);
        assert_eq!(
            broker.resolve(
                "s1",
                &id,
                InteractionAnswer::Approval(Verdict::Denied { words: None })
            ),
            Resolution::Delivered
        );
        assert_eq!(
            receiver.try_recv().unwrap(),
            InteractionAnswer::Approval(Verdict::Denied { words: None })
        );
        assert_eq!(
            broker.resolve("s1", &id, InteractionAnswer::Approval(Verdict::Approved)),
            Resolution::NotHere
        );
        assert!(broker.pending().is_empty());
    }

    /// A journal recording what the park told it, and when (relative to the card's frame).
    #[derive(Default)]
    struct Parks {
        writes: Mutex<Vec<Option<ParkedInteraction>>>,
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

        async fn parked(&self, interaction: Option<&ParkedInteraction>) -> crate::JournalOutcome {
            self.writes.lock().unwrap().push(interaction.cloned());
            self.refuse.unwrap_or(crate::JournalOutcome::Recorded)
        }
    }

    #[tokio::test]
    async fn a_park_is_answered_and_withdrawn_and_its_time_is_accounted() {
        let broker = InteractionBroker::new();
        let journal = Parks::default();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(8);
        let frames = FrameSink::new(sender, Duration::from_secs(5));
        let cancel = TurnCancel::new();
        let parks = CallParks::default();
        let parked = park(
            ParkSite {
                broker: &broker,
                journal: &journal,
                frames: &frames,
                cancel: &cancel,
                parks: &parks,
                session_id: "s1",
                tool_call_id: "call_1",
            },
            InteractionKind::Approval,
            "save_note",
            json!({"title": "x"}),
        );
        let answer = async {
            let Some(Frame::InteractionRequest {
                id, tool_call_id, ..
            }) = receiver.recv().await
            else {
                panic!("expected an interaction request");
            };
            assert_eq!(tool_call_id, "call_1");
            // The card was journaled before it was announced.
            assert_eq!(
                *journal.writes.lock().unwrap(),
                [Some(ParkedInteraction {
                    id: id.clone(),
                    kind: InteractionKind::Approval,
                })]
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
            assert!(parks.parking());
            assert_eq!(
                broker.resolve("s1", &id, InteractionAnswer::Approval(Verdict::Approved)),
                Resolution::Delivered
            );
        };
        let (result, ()) = tokio::join!(parked, answer);
        assert_eq!(result, Ok(InteractionAnswer::Approval(Verdict::Approved)));
        assert!(matches!(
            receiver.recv().await,
            Some(Frame::InteractionResolved { .. })
        ));
        assert!(broker.pending().is_empty());
        assert!(!parks.parking());
        assert_eq!(parks.asked(), Some(InteractionKind::Approval));
        assert!(parks.parked() >= Duration::from_millis(25));
        // And cleared once answered.
        assert_eq!(journal.writes.lock().unwrap().last(), Some(&None));
    }

    #[tokio::test]
    async fn a_card_the_journal_cannot_record_is_never_announced() {
        let broker = InteractionBroker::new();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(8);
        let frames = FrameSink::new(sender, Duration::from_secs(5));
        let journal = Parks {
            refuse: Some(crate::JournalOutcome::Unavailable),
            ..Parks::default()
        };
        let parked = park(
            ParkSite {
                broker: &broker,
                journal: &journal,
                frames: &frames,
                cancel: &TurnCancel::new(),
                parks: &CallParks::default(),
                session_id: "s1",
                tool_call_id: "call_1",
            },
            InteractionKind::Question,
            "ask_question",
            json!({}),
        )
        .await;
        assert_eq!(
            parked,
            Err(InteractionError::TurnEnded(
                InterruptReason::AuditUnavailable
            ))
        );
        assert!(receiver.try_recv().is_err(), "no card was announced");
        assert!(broker.pending().is_empty());
    }

    #[tokio::test]
    async fn a_park_ends_on_disconnect_or_cancellation_and_withdraws() {
        let broker = InteractionBroker::new();
        let (sender, receiver) = tokio::sync::mpsc::channel(8);
        let frames = FrameSink::new(sender, Duration::from_secs(5));
        let cancel = TurnCancel::new();
        let parks = CallParks::default();
        let site = || ParkSite {
            broker: &broker,
            journal: &crate::NoJournal,
            frames: &frames,
            cancel: &cancel,
            parks: &parks,
            session_id: "s1",
            tool_call_id: "call_1",
        };
        cancel.cancel(crate::sink::CancelReason::Cancelled);
        assert_eq!(
            park(site(), InteractionKind::Question, "ask_question", json!({})).await,
            Err(InteractionError::TurnEnded(InterruptReason::Cancelled))
        );
        assert!(broker.pending().is_empty());

        let cancel = TurnCancel::new();
        drop(receiver);
        let site = ParkSite {
            broker: &broker,
            journal: &crate::NoJournal,
            frames: &frames,
            cancel: &cancel,
            parks: &parks,
            session_id: "s1",
            tool_call_id: "call_1",
        };
        assert_eq!(
            park(site, InteractionKind::Question, "ask_question", json!({})).await,
            Err(InteractionError::ClientGone)
        );
        assert!(broker.pending().is_empty());
    }

    #[test]
    fn ask_question_prepares_the_shapes_models_emit() {
        let prepared = AskQuestion.prepare_arguments(json!({
            "questions": [{
                "question": "  Which?  ",
                "multiSelect": true,
                "options": ["  erp ", {"label": " crm ", "description": "the CRM"}],
            }]
        }));
        assert_eq!(
            prepared,
            json!({
                "questions": [{
                    "question": "Which?",
                    "multi_select": true,
                    "options": [{"label": "erp"}, {"label": "crm", "description": "the CRM"}],
                }]
            })
        );
    }
}
