//! The tool abstraction: what the assistant can *do*, implemented by the host against its live
//! state.
//!
//! Conventions:
//!
//! - **A tool never fails the turn.** What a call came to is in its type: a [`ToolOutput`], or a
//!   [`ToolError`] the model reads to correct itself — a failure, or a change that may have
//!   happened. Nothing is read out of the output itself: a value with a member named `error` in it
//!   is a value.
//! - **The input is checked before anything acts on it.** The engine runs [`Tool::prepare_input`],
//!   validates against [`Tool::input_schema`], then asks [`Tool::check_input`] — all before an
//!   approval card is shown; what is refused is answered with an error, and the tool is not called.
//! - **The model reads the whole of a call's end; a view is given what its reader needs** — its
//!   `display`, where the tool gives one. Images go to both.
//! - **Every tool declares its effect** ([`Tool::effect`]) — there is no default, because the
//!   declaration decides whether an intent is durably recorded before the call runs.
//! - **What drawboy itself writes for the model is English.**

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use serde_json::Value;

#[cfg(doc)]
use crate::clip::MAX_DISPLAY_BYTES;
use crate::engine::TurnJournal;
use crate::frame::Frame;
use crate::interact::{
    Answer, CallParks, InteractionBroker, InteractionError, ParkSite, Question, ask,
};
use crate::sink::{FrameSink, TurnCancel};
use crate::transcript::{DataPart, ToolImage};

/// What calling a tool does to the world outside the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolEffect {
    /// Reads only. Safe to call again; a call interrupted mid-run changed nothing.
    ReadOnly,
    /// Changes state. The engine durably records the call before it runs
    /// (record-before-execute), and a call interrupted mid-run is recorded as possibly executed.
    Mutating,
}

/// One capability exposed to the model.
#[async_trait]
pub trait Tool: Send + Sync {
    /// The tool's wire name (snake_case, stable — it appears in persisted transcripts).
    fn name(&self) -> &str;

    /// What the model reads to decide when to call it. Be prescriptive about *when*.
    fn description(&self) -> &str;

    /// JSON Schema of the tool's input object.
    fn input_schema(&self) -> Value;

    /// Whether calling the tool changes state outside the conversation.
    fn effect(&self) -> ToolEffect;

    /// Normalize the model's input before validation — the place for lossless compatibility shims
    /// (a renamed field, a bare string where an object is expected). Identity by default; the
    /// engine separately drops optional nulls and converts stringly scalars by the schema.
    fn prepare_input(&self, input: Value) -> Value {
        input
    }

    /// Refuse an input the schema cannot judge (a rule over its content), with the error the model
    /// reads. Runs after schema validation and before any approval card, so the user is never asked
    /// to approve a call that would be refused. Accepts by default.
    fn check_input(&self, input: &Value) -> Result<(), ToolError> {
        let _ = input;
        Ok(())
    }

    /// Run the call with its checked input.
    async fn call(&self, input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError>;
}

/// What a call gave: the value the model reads, the images it sees beside it and, where the value is
/// not what a reader needs, what the call's view is given instead.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolOutput {
    value: Value,
    display: Option<Value>,
    images: Vec<ToolImage>,
}

impl ToolOutput {
    pub fn new(value: impl Into<Value>) -> Self {
        Self {
            value: value.into(),
            display: None,
            images: Vec::new(),
        }
    }

    /// Give the call's view `display` in the place of the value: a count, an address, a shorter
    /// list — or [`Value::Null`], which shows the reader nothing of it. The model never reads it. It
    /// is recorded with the call, so a restored conversation shows the same. One longer than
    /// [`MAX_DISPLAY_BYTES`] is cut to it.
    pub fn with_display(mut self, display: impl Into<Value>) -> Self {
        self.display = Some(display.into());
        self
    }

    /// Give `image` beside the value, after any given before: a page drawn, a chart, a screenshot.
    /// The model sees it and the call's view shows it, whatever the `display` says. A model without
    /// image input reads in its place that it cannot see it, so what such a model must know stands
    /// in the value. A long conversation lets go of its older images: later requests say that one
    /// stood there.
    pub fn with_image(mut self, image: ToolImage) -> Self {
        self.images.push(image);
        self
    }

    /// What the model reads.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// What the call's view is given in the place of the value; `None` where it is given the value
    /// itself.
    pub fn display(&self) -> Option<&Value> {
        self.display.as_ref()
    }

    /// The images beside the value, in the order they were given.
    pub fn images(&self) -> &[ToolImage] {
        &self.images
    }

    pub(crate) fn into_parts(self) -> (Value, Option<Value>, Vec<ToolImage>) {
        (self.value, self.display, self.images)
    }
}

impl From<Value> for ToolOutput {
    fn from(value: Value) -> Self {
        Self::new(value)
    }
}

/// Why a call has no output, as the model reads it: a text, or an object of the host's own whose
/// `message`, where it has one, is its text.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolError(Box<Fault>);

#[derive(Clone, Debug, PartialEq)]
struct Fault {
    error: Value,
    display: Option<Value>,
    unknown: bool,
}

impl ToolError {
    /// The call failed, and changed nothing.
    pub fn failed(error: impl Into<Value>) -> Self {
        Self(Box::new(Fault {
            error: error.into(),
            display: None,
            unknown: false,
        }))
    }

    /// The call may have taken effect, and nobody can say: a remote change that timed out. The
    /// model is told to verify before it calls again, and the record keeps the call among those
    /// that may have changed something. Of a [`ToolEffect::ReadOnly`] tool, and from
    /// [`Tool::check_input`], it is a failure: nothing changed.
    pub fn unknown(error: impl Into<Value>) -> Self {
        let mut unknown = Self::failed(error);
        unknown.0.unknown = true;
        unknown
    }

    /// Give the call's view `display` in the place of the error ([`ToolOutput::with_display`]).
    pub fn with_display(mut self, display: impl Into<Value>) -> Self {
        self.0.display = Some(display.into());
        self
    }

    /// What the model reads.
    pub fn error(&self) -> &Value {
        &self.0.error
    }

    /// Whether the call may have taken effect ([`Self::unknown`]).
    pub fn is_unknown(&self) -> bool {
        self.0.unknown
    }

    /// What the call's view is given in the place of the error; `None` where it is given the error
    /// itself.
    pub fn display(&self) -> Option<&Value> {
        self.0.display.as_ref()
    }

    pub(crate) fn into_parts(self) -> (Value, Option<Value>) {
        (self.0.error, self.0.display)
    }
}

/// The error's text: itself, or its `message`; an object without one as JSON.
impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let error = self.error();
        match error.as_str().or_else(|| error["message"].as_str()) {
            Some(text) => f.write_str(text),
            None => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ToolError {}

impl From<&str> for ToolError {
    fn from(error: &str) -> Self {
        Self::failed(error)
    }
}

impl From<String> for ToolError {
    fn from(error: String) -> Self {
        Self::failed(error)
    }
}

impl From<Value> for ToolError {
    fn from(error: Value) -> Self {
        Self::failed(error)
    }
}

/// A tool behind a pointer is the tool.
macro_rules! tool_behind {
    ($pointer:ident) => {
        #[async_trait]
        impl<T: Tool + ?Sized> Tool for $pointer<T> {
            fn name(&self) -> &str {
                (**self).name()
            }

            fn description(&self) -> &str {
                (**self).description()
            }

            fn input_schema(&self) -> Value {
                (**self).input_schema()
            }

            fn effect(&self) -> ToolEffect {
                (**self).effect()
            }

            fn prepare_input(&self, input: Value) -> Value {
                (**self).prepare_input(input)
            }

            fn check_input(&self, input: &Value) -> Result<(), ToolError> {
                (**self).check_input(input)
            }

            async fn call(
                &self,
                input: Value,
                context: &ToolContext,
            ) -> Result<ToolOutput, ToolError> {
                (**self).call(input, context).await
            }
        }
    };
}

tool_behind!(Box);
tool_behind!(Arc);

/// What one running tool call can reach: its identity, the client's stream (for host data parts),
/// and the user (for clarifying questions).
///
/// A turn gives each call its own. [`Self::detached`] makes one with no turn behind it, for a host
/// that calls a tool of its own outside a conversation, a test among them:
///
/// ```
/// # use drawboy::{Tool, ToolContext, ToolError, ToolOutput};
/// # use serde_json::json;
/// # async fn renames(rename_file: impl Tool) -> Result<(), ToolError> {
/// let context = ToolContext::detached("call-1");
/// let output = rename_file.call(json!({ "from": "a.txt", "to": "b.txt" }), &context).await?;
/// assert_eq!(output.value()["renamed"], true);
/// assert_eq!(context.data().len(), 1);
/// # Ok(())
/// # }
/// ```
pub struct ToolContext {
    call_id: String,
    session_id: String,
    /// `None`: nobody reads the call's stream, and nobody is there to ask.
    turn: Option<CallTurn>,
    data: Mutex<Vec<DataPart>>,
}

/// The turn behind a call: its streams, and what the call asks through it.
pub(crate) struct CallTurn {
    /// The tool's name.
    pub(crate) name: String,
    pub(crate) frames: FrameSink,
    pub(crate) broker: Arc<InteractionBroker>,
    pub(crate) journal: Arc<dyn TurnJournal>,
    pub(crate) cancel: TurnCancel,
    pub(crate) parks: CallParks,
}

impl ToolContext {
    /// A context with no turn behind it. What the call emits is kept for whoever asks
    /// ([`Self::data`]), a question finds nobody ([`InteractionError::NobodyToAsk`]), and nothing
    /// cancels it.
    pub fn detached(call_id: impl Into<String>) -> Self {
        Self {
            call_id: call_id.into(),
            session_id: String::new(),
            turn: None,
            data: Mutex::default(),
        }
    }

    pub(crate) fn of_turn(call_id: String, session_id: String, turn: CallTurn) -> Self {
        Self {
            turn: Some(turn),
            ..Self::detached(call_id).with_session_id(session_id)
        }
    }

    /// The context as of a call in the session `session_id`, for a tool that reads it.
    pub fn with_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.session_id = session_id.into();
        self
    }

    /// This call's id — the protocol's `tool_call_id`.
    pub fn call_id(&self) -> &str {
        &self.call_id
    }

    /// The session the turn belongs to; empty for a detached call that was given none.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Whether the turn must stop: the user cancelled it, the client left, the session went to
    /// another turn, or the server is shutting down.
    pub fn is_cancelled(&self) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|turn| turn.cancel.is_cancelled() || turn.frames.is_closed())
    }

    /// Resolves once the turn must stop ([`Self::is_cancelled`]). A call that changes state is
    /// never cut short: it may wait on this beside its work, and end early and cleanly.
    pub async fn cancelled(&self) {
        let Some(turn) = &self.turn else {
            return std::future::pending().await;
        };
        tokio::select! {
            () = turn.cancel.cancelled() => {}
            () = turn.frames.closed() => {}
        }
    }

    /// Stream a host extension part (PROTOCOL.md §3.6 `data`) to the client and record it with
    /// this call's result, so a restored session renders it in the same place. Best-effort toward
    /// the client: a gone client just misses it.
    pub async fn emit_data(&self, data_type: impl Into<String>, payload: Value) {
        let part = DataPart {
            data_type: data_type.into(),
            payload,
        };
        self.emitted().push(part.clone());
        let Some(turn) = &self.turn else {
            return;
        };
        let _ = turn
            .frames
            .send(Frame::Data {
                tool_call_id: self.call_id.clone(),
                data_type: part.data_type,
                payload: part.payload,
            })
            .await;
    }

    /// The parts the call emitted so far, in order.
    pub fn data(&self) -> Vec<DataPart> {
        self.emitted().clone()
    }

    /// Ask the user questions on a card and wait for the answers: one a question, in the order
    /// asked, each choosing among what its question offers or giving the user's own words. The wait
    /// is not charged against the tool's runtime budget. Asked while another card of the call
    /// waits, the questions wait for that card first.
    pub async fn ask(&self, questions: Vec<Question>) -> Result<Vec<Answer>, InteractionError> {
        let site = self.turn.as_ref().map(|turn| ParkSite {
            broker: &turn.broker,
            journal: &*turn.journal,
            frames: &turn.frames,
            cancel: &turn.cancel,
            parks: &turn.parks,
            session_id: &self.session_id,
            tool_call_id: &self.call_id,
            name: &turn.name,
        });
        ask(site, questions).await
    }

    fn emitted(&self) -> MutexGuard<'_, Vec<DataPart>> {
        self.data.lock().expect("tool data poisoned")
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn a_detached_call_keeps_what_it_emits_and_finds_nobody_to_ask() {
        let context = ToolContext::detached("call-1").with_session_id("session-1");
        assert_eq!(
            (context.call_id(), context.session_id()),
            ("call-1", "session-1")
        );
        context.emit_data("notes.saved", json!({ "id": 7 })).await;
        assert_eq!(
            context.data(),
            [DataPart {
                data_type: "notes.saved".to_owned(),
                payload: json!({ "id": 7 }),
            }]
        );

        let which = || Question::new("which", "Which one?");
        assert_eq!(
            context.ask(vec![which()]).await,
            Err(InteractionError::NobodyToAsk)
        );
        // What no card could hold is said first, as it would be in a turn.
        assert!(matches!(
            context.ask(vec![which(), which()]).await,
            Err(InteractionError::InvalidQuestions(_))
        ));

        assert!(!context.is_cancelled());
        let waited = tokio::time::timeout(Duration::from_millis(10), context.cancelled()).await;
        assert!(waited.is_err(), "nothing cancels it");
    }

    #[test]
    fn what_a_call_came_to_reads_back() {
        let output = ToolOutput::new(json!([1, 2])).with_display(2);
        assert_eq!(
            (output.value(), output.display()),
            (&json!([1, 2]), Some(&json!(2)))
        );
        let error = ToolError::unknown("it timed out").with_display(Value::Null);
        assert!(error.is_unknown());
        assert_eq!(
            (error.error(), error.display()),
            (&json!("it timed out"), Some(&Value::Null))
        );
        assert!(!ToolError::from("no such file").is_unknown());

        for (error, text) in [
            (json!("no such file"), "no such file"),
            (
                json!({ "code": 7, "message": "it is locked" }),
                "it is locked",
            ),
            (json!({ "code": 7 }), r#"{"code":7}"#),
        ] {
            assert_eq!(ToolError::from(error).to_string(), text);
        }
    }
}
