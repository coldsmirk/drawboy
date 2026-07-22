//! The interaction bridge: tools that park mid-turn on a user decision.
//!
//! Two tools speak it — [`AskQuestion`] (the model asks clarifying questions on a card) and
//! [`RequiresApproval`] (a mutating tool waits for the user's confirmation before executing).
//! The tool's `call` future registers a oneshot with the [`InteractionBroker`], emits a
//! [`Frame::InteractionRequest`] over the turn's frame stream, and awaits the answer — rig's
//! multi-turn stream is simply parked on the pending tool future, so the turn stays alive and
//! continues in place once the user responds.
//!
//! The wait is unbounded (a human decision has no legitimate deadline); the escapes are the user
//! resolving the card, or the turn's frame channel closing (SSE disconnect — the turn's one
//! cancellation signal). The answer arrives through the host kit's interactions endpoint,
//! relayed across replicas by the host's `InteractionRelay` (the broker itself is
//! process-local).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::frame::{Frame, InteractionKind};
use crate::tool::Tool;

/// Re-arms this turn's session lease and answers whether the turn is still current — injected
/// by the host, which owns the store. [`RequiresApproval`] calls it the moment an approval
/// arrives, before the wrapped tool executes: an approval card can be answered long after the
/// turn's lease lapsed, and a turn that was superseded must not execute a mutation whose
/// transcript record would be discarded by the successor's fence (the mutation would happen
/// invisibly). The probe is a fenced *renewal*, not a read — a bare check would leave the
/// mutation's whole runtime open to a successor's claim; re-leasing closes that window. Same
/// semantics as the commit fence: expiry alone is fine — only a *successor's claim* revokes
/// the turn.
pub type LeaseProbe = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

/// A probe for hosts without a lease concept (tests, single-shot embeddings): always current.
pub fn always_current_lease() -> LeaseProbe {
    Arc::new(|| Box::pin(async { true }))
}

/// The marker key a denied approval's error value carries alongside `error`, so the turn loop
/// (and the stored-transcript derivation) can classify the result as *denied* rather than a
/// generic tool failure — never a substring scan over the message.
pub(crate) const DENIED_KEY: &str = "denied";

/// Wall-clock accounting of the time a turn spends parked on a human decision (an approval or
/// question card). One per turn, shared between the interaction tools — which hold an
/// [`InteractionPause`] guard across each park — and the turn loop, which extends the pending
/// tool poll's allowance by [`Self::total`]: a human decision has no legitimate deadline (the
/// park already self-cancels on disconnect), so charging the wait against the executing tool's
/// budget would abort legitimately slow approvals — and record a false "may have executed"
/// verdict for a mutation whose approval never arrived.
#[derive(Clone, Default)]
pub struct InteractionPauses {
    inner: Arc<Mutex<PauseClock>>,
}

#[derive(Default)]
struct PauseClock {
    /// Folded time of completed parks.
    total: Duration,
    /// Live parks (tools run sequentially, so >1 is theoretical; the count keeps the arithmetic
    /// exact regardless).
    depth: usize,
    /// When the outermost live park began.
    since: Option<Instant>,
}

impl InteractionPauses {
    pub fn new() -> Self {
        Self::default()
    }

    /// Total parked time so far, INCLUDING a live park — monotone within a turn, which is what
    /// lets the turn loop's allowance (`budget + total()`) grow in lockstep while the user is
    /// still deciding.
    pub fn total(&self) -> Duration {
        let clock = self.inner.lock().expect("interaction pause clock poisoned");
        clock.total + clock.since.map(|since| since.elapsed()).unwrap_or_default()
    }

    /// Whether a park is live right now — the turn loop coarsens its wakeups while one is.
    pub fn active(&self) -> bool {
        self.inner
            .lock()
            .expect("interaction pause clock poisoned")
            .depth
            > 0
    }

    /// Begin a park; the time is uncharged until the guard drops.
    fn begin_pause(&self) -> InteractionPause {
        let mut clock = self.inner.lock().expect("interaction pause clock poisoned");
        clock.depth += 1;
        if clock.since.is_none() {
            clock.since = Some(Instant::now());
        }
        InteractionPause {
            pauses: self.clone(),
        }
    }
}

/// A live park: folds its parked time into the clock on drop — any exit (answer, disconnect,
/// cancellation of the whole park) ends the pause.
struct InteractionPause {
    pauses: InteractionPauses,
}

impl Drop for InteractionPause {
    fn drop(&mut self) {
        let mut clock = self
            .pauses
            .inner
            .lock()
            .expect("interaction pause clock poisoned");
        clock.depth -= 1;
        if clock.depth == 0
            && let Some(since) = clock.since.take()
        {
            clock.total += since.elapsed();
        }
    }
}

/// The queue of announced-but-unsettled tool call ids, in announcement order. rig executes a
/// round's calls sequentially in that order inside the stream poll, so the queue **front** is
/// the currently-executing call — which is how a parked interaction tool learns its own call id
/// (rig's dyn tool interface hands a tool only its arguments). The turn loop pushes on
/// announcement and pops on result; outside a turn (unit tests, bare tool calls) the queue is
/// empty and the binding degrades to `None`.
#[derive(Clone, Default)]
pub struct ExecutionCursor(Arc<Mutex<VecDeque<String>>>);

impl ExecutionCursor {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn announce(&self, call_id: String) {
        self.0
            .lock()
            .expect("execution cursor poisoned")
            .push_back(call_id);
    }

    pub(crate) fn settle(&self, call_id: &str) {
        let mut queue = self.0.lock().expect("execution cursor poisoned");
        if let Some(position) = queue.iter().position(|id| id == call_id) {
            queue.remove(position);
        }
    }

    /// The call executing right now, when determinate.
    pub fn current(&self) -> Option<String> {
        self.0
            .lock()
            .expect("execution cursor poisoned")
            .front()
            .cloned()
    }
}

/// The process-local registry of parked interactions. One per process, shared across sessions —
/// ids are process-unique opaque strings (the broker mints UUID-formatted ones), so there is
/// nothing to scope.
#[derive(Default)]
pub struct InteractionBroker {
    pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
}

impl InteractionBroker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a new pending interaction; the tool awaits the receiver.
    fn begin(&self) -> (String, oneshot::Receiver<Value>) {
        let (sender, receiver) = oneshot::channel();
        let id = Uuid::new_v4().to_string();
        self.pending
            .lock()
            .expect("interaction broker lock poisoned")
            .insert(id.clone(), sender);
        (id, receiver)
    }

    /// Resolve a pending interaction with the user's response. `false` when the id is unknown
    /// here — already resolved, abandoned, or parked on another replica.
    pub fn resolve(&self, id: &str, response: Value) -> bool {
        let sender = self
            .pending
            .lock()
            .expect("interaction broker lock poisoned")
            .remove(id);
        match sender {
            Some(sender) => sender.send(response).is_ok(),
            None => false,
        }
    }

    /// Drop a pending interaction (the waiting tool gave up); a late answer then reads as
    /// unknown.
    fn abandon(&self, id: &str) {
        self.pending
            .lock()
            .expect("interaction broker lock poisoned")
            .remove(id);
    }

    #[cfg(test)]
    fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .expect("interaction broker lock poisoned")
            .len()
    }
}

/// The turn-scoped collaborators every interaction tool shares: the broker its parks register
/// with, the frame stream its cards ride, the pause clock that keeps parked time uncharged,
/// and the cursor that names the executing call. One per turn; the host clones it into each
/// interaction tool it constructs.
#[derive(Clone)]
pub struct InteractionContext {
    pub broker: Arc<InteractionBroker>,
    pub frames: mpsc::Sender<Frame>,
    pub pauses: InteractionPauses,
    pub cursor: ExecutionCursor,
}

/// Deregisters the pending entry on drop — the single owner of broker cleanup for one park.
/// A park can end without ever reaching an explicit exit path: the whole tool future is
/// cancelled when the turn aborts at a poll boundary, and a dropped receiver must take its
/// sender entry with it, or the broker map grows forever (and a late answer "resolves" into
/// nowhere). After a normal resolution the entry is already gone and the drop is a no-op.
struct Deregister<'a> {
    broker: &'a InteractionBroker,
    id: String,
}

impl Drop for Deregister<'_> {
    fn drop(&mut self) {
        self.broker.abandon(&self.id);
    }
}

/// Park until the user resolves the interaction (the receiver) or the turn's frame channel
/// closes (SSE disconnect). The error string is model-facing. The park holds an
/// [`InteractionPause`], so the turn loop's tool budget stops charging while the human decides;
/// broker cleanup on every exit belongs to the caller's [`Deregister`] guard.
async fn await_user(
    context: &InteractionContext,
    receiver: oneshot::Receiver<Value>,
) -> Result<Value, &'static str> {
    let _pause = context.pauses.begin_pause();
    tokio::select! {
        response = receiver => response.map_err(|_| "the interaction was cancelled"),
        _ = context.frames.closed() => Err("the user's client disconnected before responding"),
    }
}

/// Emit the interaction request; a send failure means the client is already gone. Returns the
/// executing call id the request was bound to (reused by the resolved frame).
async fn request_interaction(
    context: &InteractionContext,
    id: &str,
    kind: InteractionKind,
    name: &str,
    payload: Value,
) -> Result<Option<String>, ()> {
    let tool_call_id = context.cursor.current();
    context
        .frames
        .send(Frame::InteractionRequest {
            id: id.to_owned(),
            tool_call_id: tool_call_id.clone(),
            kind,
            name: name.to_owned(),
            payload,
        })
        .await
        .map(|()| tool_call_id)
        .map_err(|_| ())
}

/// Announce that the park settled (an answer arrived) — clears the card in every view before
/// the tool's outcome frame lands. Best-effort: a gone client has no card to clear.
async fn announce_resolved(context: &InteractionContext, id: &str, tool_call_id: Option<String>) {
    let _ = context
        .frames
        .send(Frame::InteractionResolved {
            id: id.to_owned(),
            tool_call_id,
        })
        .await;
}

/// The `ask_question` tool: clarifying questions rendered as an interactive card. The answers
/// come back as the tool result, so the model reads them exactly where it asked.
pub struct AskQuestion {
    context: InteractionContext,
}

impl AskQuestion {
    pub const NAME: &'static str = "ask_question";

    pub fn new(context: InteractionContext) -> Self {
        Self { context }
    }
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
                                "description": "Question text (in the user's language), shown to the user verbatim.",
                            },
                            "options": {
                                "type": "array",
                                "description": "Concrete candidate answers; omit or [] for free-text only (a free-text choice is always added by the card).",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": { "type": "string", "description": "Option text shown to the user." },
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

    async fn call(&self, input: Value) -> Value {
        let questions = match normalize_questions(&input) {
            Ok(questions) => questions,
            Err(message) => return json!({ "error": message }),
        };
        let (id, receiver) = self.context.broker.begin();
        let _deregister = Deregister {
            broker: &self.context.broker,
            id: id.clone(),
        };
        let Ok(tool_call_id) = request_interaction(
            &self.context,
            &id,
            InteractionKind::Question,
            Self::NAME,
            json!({ "questions": questions }),
        )
        .await
        else {
            return json!({ "error": "the user's client disconnected before the question could be shown" });
        };
        match await_user(&self.context, receiver).await {
            // The card answers with {"answers": [{question, selected: [...]}]} in question order.
            Ok(response) => {
                announce_resolved(&self.context, &id, tool_call_id).await;
                response
            }
            Err(message) => json!({ "error": message }),
        }
    }
}

/// Wrap a mutating tool so its execution waits for the user's explicit approval. The card shows
/// the pending action (tool name + arguments); denial returns an error result the model is told
/// to treat as final, marked `denied` so the wire classifies it distinctly.
pub struct RequiresApproval {
    inner: Box<dyn Tool>,
    /// The inner description plus the approval notice, composed once (the trait hands out
    /// `&str`).
    description: String,
    context: InteractionContext,
    /// See [`LeaseProbe`]: consulted after approval, before execution.
    lease: LeaseProbe,
}

impl RequiresApproval {
    pub fn new(inner: Box<dyn Tool>, context: InteractionContext, lease: LeaseProbe) -> Self {
        let description = format!(
            "{} This tool has real side effects: a confirmation card is shown to the user \
             automatically and execution waits for their approval — you never need to ask for \
             permission in chat first.",
            inner.description()
        );
        Self {
            inner,
            description,
            context,
            lease,
        }
    }
}

#[async_trait]
impl Tool for RequiresApproval {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        self.inner.input_schema()
    }

    fn mutating(&self) -> bool {
        // The wrapper exists because the inner tool has real side effects — the same fact that
        // makes the turn loop checkpoint an intent before execution (see `Tool::mutating`).
        true
    }

    async fn call(&self, input: Value) -> Value {
        let (id, receiver) = self.context.broker.begin();
        let _deregister = Deregister {
            broker: &self.context.broker,
            id: id.clone(),
        };
        let Ok(tool_call_id) = request_interaction(
            &self.context,
            &id,
            InteractionKind::Approval,
            self.inner.name(),
            input.clone(),
        )
        .await
        else {
            return json!({ "error": "the user's client disconnected; the action was NOT executed" });
        };
        match await_user(&self.context, receiver).await {
            Ok(response) if response.get("approved").and_then(Value::as_bool) == Some(true) => {
                announce_resolved(&self.context, &id, tool_call_id).await;
                // The approval may arrive long after this turn's lease lapsed. If a successor
                // has claimed the session since, this turn's transcript will be discarded — so
                // the mutation must not run either: an invisible side effect is worse than a
                // declined one. When the turn IS still current, the probe re-arms the lease,
                // so the mutation runs under a live lease rather than in a claimable window.
                if !(self.lease)().await {
                    return json!({
                        "error": "this conversation turn was superseded by a newer one before the approval arrived; the action was NOT executed — ask again in the current conversation if it is still wanted",
                    });
                }
                self.inner.call(input).await
            }
            Ok(_) => {
                announce_resolved(&self.context, &id, tool_call_id).await;
                json!({
                    "error": "The user declined this operation on the confirmation card. Do not retry it; ask the user in chat if a different approach is needed.",
                    DENIED_KEY: true,
                })
            }
            Err(message) => {
                json!({ "error": format!("{message}; the action was NOT executed") })
            }
        }
    }
}

/// Coerce the model's questions into the canonical card shape, or explain precisely what is
/// wrong (the error becomes the tool result, so the model can self-correct in one round).
fn normalize_questions(input: &Value) -> Result<Vec<Value>, String> {
    let questions = input
        .get("questions")
        .and_then(Value::as_array)
        .filter(|questions| !questions.is_empty())
        .ok_or("ask_question requires a non-empty 'questions' array")?;

    questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let text = question
                .get("question")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or(format!(
                    "questions[{index}].question must be a non-empty string"
                ))?;
            let options = match question.get("options") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(options)) => options
                    .iter()
                    .enumerate()
                    .map(|(option_index, option)| {
                        normalize_option(option).ok_or(format!(
                            "questions[{index}].options[{option_index}] must be a string or an object with a 'label' string"
                        ))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                Some(_) => {
                    return Err(format!("questions[{index}].options must be an array"));
                }
            };
            // Accept the snake_case schema name and the camelCase the models habitually emit.
            let multi_select = question
                .get("multi_select")
                .or_else(|| question.get("multiSelect"))
                .and_then(coerce_bool)
                .unwrap_or(false);
            Ok(json!({
                "question": text,
                "options": options,
                "multi_select": multi_select,
            }))
        })
        .collect()
}

/// One option: a plain string or `{label, description?}`.
fn normalize_option(option: &Value) -> Option<Value> {
    match option {
        Value::String(label) if !label.trim().is_empty() => Some(json!({ "label": label.trim() })),
        Value::Object(_) => {
            let label = option
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|label| !label.is_empty())?;
            let description = option
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|description| !description.is_empty());
            match description {
                Some(description) => Some(json!({ "label": label, "description": description })),
                None => Some(json!({ "label": label })),
            }
        }
        _ => None,
    }
}

/// Booleans, plus the stringly booleans models emit.
fn coerce_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(flag) => Some(*flag),
        Value::String(text) => match text.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(frames: mpsc::Sender<Frame>) -> InteractionContext {
        InteractionContext {
            broker: Arc::new(InteractionBroker::new()),
            frames,
            pauses: InteractionPauses::new(),
            cursor: ExecutionCursor::new(),
        }
    }

    #[tokio::test]
    async fn broker_resolves_pending_and_refuses_unknown() {
        let broker = InteractionBroker::new();
        let (id, receiver) = broker.begin();
        assert!(broker.resolve(&id, json!({"approved": true})));
        assert_eq!(receiver.await.unwrap(), json!({"approved": true}));
        // Second resolve (and any unknown id) refuses.
        assert!(!broker.resolve(&id, json!({})));
        assert!(!broker.resolve("no-such-id", json!({})));
    }

    #[test]
    fn questions_normalize_and_coerce_model_variants() {
        let normalized = normalize_questions(&json!({
            "questions": [
                { "question": " 用哪个应用？ ", "options": ["erp", {"label": "crm", "description": "客服系统"}], "multiSelect": "true" },
                { "question": "自由输入？" },
            ]
        }))
        .unwrap();
        assert_eq!(normalized[0]["question"], json!("用哪个应用？"));
        assert_eq!(normalized[0]["options"][0], json!({"label": "erp"}));
        assert_eq!(
            normalized[0]["options"][1],
            json!({"label": "crm", "description": "客服系统"})
        );
        assert_eq!(normalized[0]["multi_select"], json!(true));
        assert_eq!(normalized[1]["options"], json!([]));
        assert_eq!(normalized[1]["multi_select"], json!(false));

        assert!(normalize_questions(&json!({})).is_err());
        assert!(normalize_questions(&json!({"questions": []})).is_err());
        assert!(
            normalize_questions(&json!({"questions": [{"question": ""}]}))
                .unwrap_err()
                .contains("questions[0].question")
        );
    }

    #[test]
    fn cursor_front_names_the_executing_call() {
        let cursor = ExecutionCursor::new();
        assert_eq!(cursor.current(), None);
        cursor.announce("call_1".into());
        cursor.announce("call_2".into());
        assert_eq!(cursor.current().as_deref(), Some("call_1"));
        cursor.settle("call_1");
        assert_eq!(cursor.current().as_deref(), Some("call_2"));
        cursor.settle("call_2");
        assert_eq!(cursor.current(), None);
    }

    struct Marker;

    #[async_trait]
    impl Tool for Marker {
        fn name(&self) -> &str {
            "put_marker"
        }
        fn description(&self) -> &str {
            "Write a marker."
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        async fn call(&self, input: Value) -> Value {
            json!({ "wrote": input })
        }
    }

    #[tokio::test]
    async fn approval_gates_execution_on_the_user_decision() {
        let (frames, mut receiver) = mpsc::channel::<Frame>(8);
        let ctx = context(frames);
        let broker = ctx.broker.clone();
        let tool = RequiresApproval::new(Box::new(Marker), ctx, always_current_lease());
        assert_eq!(tool.name(), "put_marker");
        assert!(tool.description().contains("confirmation card"));

        // Approve → the inner tool runs; a resolved frame precedes the return.
        let user = tokio::spawn(async move {
            let Some(Frame::InteractionRequest {
                id,
                kind,
                name,
                payload,
                ..
            }) = receiver.recv().await
            else {
                panic!("expected an interaction request");
            };
            assert_eq!(kind, InteractionKind::Approval);
            assert_eq!(name, "put_marker");
            assert_eq!(payload, json!({"value": 1}));
            assert!(broker.resolve(&id, json!({"approved": true})));
            let Some(Frame::InteractionResolved { id: resolved, .. }) = receiver.recv().await
            else {
                panic!("expected an interaction_resolved frame");
            };
            assert_eq!(resolved, id);

            // Second round: deny.
            let Some(Frame::InteractionRequest { id, .. }) = receiver.recv().await else {
                panic!("expected a second interaction request");
            };
            assert!(broker.resolve(&id, json!({"approved": false})));
            receiver
        });

        let approved = tool.call(json!({"value": 1})).await;
        assert_eq!(approved, json!({"wrote": {"value": 1}}));

        let denied = tool.call(json!({"value": 2})).await;
        assert!(
            denied["error"]
                .as_str()
                .unwrap()
                .contains("declined this operation")
        );
        assert_eq!(denied[DENIED_KEY], json!(true), "denials carry the marker");
        drop(user.await.unwrap());
    }

    #[tokio::test]
    async fn a_superseded_turn_refuses_an_arrived_approval() {
        let (frames, mut receiver) = mpsc::channel::<Frame>(8);
        let ctx = context(frames);
        let broker = ctx.broker.clone();
        // A probe reporting "another turn claimed the session": approval must not execute.
        let stale: LeaseProbe = Arc::new(|| Box::pin(async { false }));
        let tool = RequiresApproval::new(Box::new(Marker), ctx, stale);

        let user = tokio::spawn(async move {
            let Some(Frame::InteractionRequest { id, .. }) = receiver.recv().await else {
                panic!("expected an interaction request");
            };
            assert!(broker.resolve(&id, json!({"approved": true})));
            receiver
        });

        let outcome = tool.call(json!({"value": 3})).await;
        assert!(
            outcome["error"].as_str().unwrap().contains("NOT executed"),
            "an approval arriving after supersession must not run the tool: {outcome}"
        );
        drop(user.await.unwrap());
    }

    #[tokio::test]
    async fn a_gone_client_unparks_the_wait() {
        let (frames, receiver) = mpsc::channel::<Frame>(8);
        let ctx = context(frames);
        let broker = ctx.broker.clone();
        let tool = AskQuestion::new(ctx);
        drop(receiver);
        let result = tool
            .call(json!({"questions": [{"question": "在吗？"}]}))
            .await;
        assert!(result["error"].as_str().unwrap().contains("disconnected"));
        assert_eq!(broker.pending_count(), 0, "the failed park deregistered");
    }

    #[tokio::test]
    async fn a_cancelled_park_deregisters_its_broker_entry() {
        // The turn can abort at a poll boundary and drop the whole parked tool future — the
        // exact path a ToolTimeout break takes. The Deregister guard must remove the sender:
        // leaked entries would grow the map forever and swallow late answers silently.
        let (frames, receiver) = mpsc::channel::<Frame>(8);
        let ctx = context(frames);
        let broker = ctx.broker.clone();
        let tool = AskQuestion::new(ctx);
        {
            let call = tool.call(json!({"questions": [{"question": "在吗？"}]}));
            tokio::pin!(call);
            // Poll long enough to register and park, then drop the future (scope exit).
            assert!(
                tokio::time::timeout(Duration::from_millis(50), call.as_mut())
                    .await
                    .is_err(),
                "the park must still be waiting"
            );
            assert_eq!(broker.pending_count(), 1, "the park is registered");
        }
        assert_eq!(
            broker.pending_count(),
            0,
            "dropping the parked future must deregister its entry"
        );
        drop(receiver);
    }

    #[test]
    fn the_pause_clock_folds_parked_time_and_reports_liveness() {
        let pauses = InteractionPauses::new();
        assert!(!pauses.active());
        assert_eq!(pauses.total(), Duration::ZERO);
        let guard = pauses.begin_pause();
        assert!(pauses.active());
        std::thread::sleep(Duration::from_millis(15));
        assert!(
            pauses.total() >= Duration::from_millis(10),
            "a live park accrues"
        );
        drop(guard);
        assert!(!pauses.active());
        let frozen = pauses.total();
        std::thread::sleep(Duration::from_millis(15));
        assert_eq!(pauses.total(), frozen, "time stops accruing after the park");
    }
}
