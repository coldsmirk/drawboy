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
//!   `display`, where the tool gives one.
//! - **Every tool declares its effect** ([`Tool::effect`]) — there is no default, because the
//!   declaration decides whether an intent is durably recorded before the call runs.
//! - **What drawboy itself writes for the model is English.**

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;

use crate::engine::TurnJournal;
use crate::frame::Frame;
use crate::interact::{
    Answer, CallParks, InteractionBroker, InteractionError, ParkSite, Question, ask,
};
use crate::schema::ArgumentSchema;
use crate::sink::{FrameSink, TurnCancel};
use crate::transcript::DataPart;

/// Default ceiling on how long one tool call may run (time parked on the user excluded). It is
/// the backstop against a hung tool holding the turn — and its session lease — forever, never the
/// working bound; raise it with [`ToolSet::max_tool_runtime`] for tools that legitimately run
/// longer.
pub const DEFAULT_MAX_TOOL_RUNTIME: Duration = Duration::from_secs(900);

/// The name of the engine's built-in group loader (see [`ToolGroup`]); reserved.
pub const LOAD_TOOL_GROUP: &str = "load_tool_group";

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

/// What a call gave: the value the model reads and, where it is not what a reader needs, what its
/// view is given instead.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolOutput {
    value: Value,
    display: Option<Value>,
}

impl ToolOutput {
    pub fn new(value: impl Into<Value>) -> Self {
        Self {
            value: value.into(),
            display: None,
        }
    }

    /// Give the call's view `display` in the place of the value: a count, an address, a shorter
    /// list — or [`Value::Null`], which shows the reader nothing. The model never reads it. It is
    /// recorded with the call, so a restored conversation shows the same.
    pub fn display(mut self, display: impl Into<Value>) -> Self {
        self.display = Some(display.into());
        self
    }

    pub(crate) fn into_parts(self) -> (Value, Option<Value>) {
        (self.value, self.display)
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
pub struct ToolError {
    error: Value,
    display: Option<Value>,
    unknown: bool,
}

impl ToolError {
    /// The call failed, and changed nothing.
    pub fn failed(error: impl Into<Value>) -> Self {
        Self {
            error: error.into(),
            display: None,
            unknown: false,
        }
    }

    /// The call may have taken effect, and nobody can say: a remote change that timed out. The
    /// model is told to verify before it calls again, and the record keeps the call among those
    /// that may have changed something. Of a [`ToolEffect::ReadOnly`] tool, and from
    /// [`Tool::check_input`], it is a failure: nothing changed.
    pub fn unknown(error: impl Into<Value>) -> Self {
        Self {
            unknown: true,
            ..Self::failed(error)
        }
    }

    /// Give the call's view `display` in the place of the error ([`ToolOutput::display`]).
    pub fn display(mut self, display: impl Into<Value>) -> Self {
        self.display = Some(display.into());
        self
    }

    pub(crate) fn is_unknown(&self) -> bool {
        self.unknown
    }

    pub(crate) fn into_parts(self) -> (Value, Option<Value>) {
        (self.error, self.display)
    }
}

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

#[async_trait]
impl<T: Tool + ?Sized> Tool for Box<T> {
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

    async fn call(&self, input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        (**self).call(input, context).await
    }
}

/// What one running tool call can reach: its identity, the client's stream (for host data parts),
/// and the user (for clarifying questions).
pub struct ToolContext {
    call_id: String,
    name: String,
    session_id: String,
    frames: FrameSink,
    broker: Arc<InteractionBroker>,
    journal: Arc<dyn TurnJournal>,
    cancel: TurnCancel,
    parks: CallParks,
    data: Mutex<Vec<DataPart>>,
}

impl ToolContext {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        call_id: String,
        name: String,
        session_id: String,
        frames: FrameSink,
        broker: Arc<InteractionBroker>,
        journal: Arc<dyn TurnJournal>,
        cancel: TurnCancel,
        parks: CallParks,
    ) -> Self {
        Self {
            call_id,
            name,
            session_id,
            frames,
            broker,
            journal,
            cancel,
            parks,
            data: Mutex::new(Vec::new()),
        }
    }

    /// This call's id — the protocol's `tool_call_id`.
    pub fn call_id(&self) -> &str {
        &self.call_id
    }

    /// The session the turn belongs to.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Stream a host extension part (PROTOCOL.md §3.5 `data`) to the client and record it with
    /// this call's result, so a restored session renders it in the same place. Best-effort toward
    /// the client: a gone client just misses it.
    pub async fn emit_data(&self, data_type: impl Into<String>, payload: Value) {
        let part = DataPart {
            data_type: data_type.into(),
            payload,
        };
        self.data
            .lock()
            .expect("tool data poisoned")
            .push(part.clone());
        let _ = self
            .frames
            .send(Frame::Data {
                tool_call_id: self.call_id.clone(),
                data_type: part.data_type,
                payload: part.payload,
            })
            .await;
    }

    /// Ask the user questions on a card and wait for the answers: one a question, in the order
    /// asked, each choosing among what its question offers or giving the user's own words. The wait
    /// is not charged against the tool's runtime budget. Asked while another card of the call
    /// waits, the questions wait for that card first.
    pub async fn ask(&self, questions: Vec<Question>) -> Result<Vec<Answer>, InteractionError> {
        ask(self.park_site(), questions).await
    }

    fn park_site(&self) -> ParkSite<'_> {
        ParkSite {
            broker: &self.broker,
            journal: &*self.journal,
            frames: &self.frames,
            cancel: &self.cancel,
            parks: &self.parks,
            session_id: &self.session_id,
            tool_call_id: &self.call_id,
            name: &self.name,
        }
    }

    pub(crate) fn take_data(&self) -> Vec<DataPart> {
        std::mem::take(&mut *self.data.lock().expect("tool data poisoned"))
    }
}

/// One tool as the engine holds it: the tool, its compiled argument schema, and its policy.
pub(crate) struct RegisteredTool {
    pub(crate) tool: Box<dyn Tool>,
    pub(crate) schema: ArgumentSchema,
    pub(crate) requires_approval: bool,
    /// The description the model reads — the tool's own, plus the approval notice when gated.
    pub(crate) description: String,
}

impl RegisteredTool {
    fn new(tool: Box<dyn Tool>, requires_approval: bool) -> Self {
        let name = tool.name().to_owned();
        assert!(
            !name.is_empty(),
            "a tool needs a name: providers refuse an empty one"
        );
        assert!(
            name != LOAD_TOOL_GROUP,
            "`{LOAD_TOOL_GROUP}` is reserved for drawboy's group loader"
        );
        let schema = ArgumentSchema::compile(tool.input_schema()).unwrap_or_else(|error| {
            panic!("tool `{name}` declares an invalid input schema: {error}")
        });
        let description = if requires_approval {
            format!(
                "{} This tool has real side effects: a confirmation card is shown to the user \
                 automatically and execution waits for their approval — you never need to ask \
                 for permission in chat first.",
                tool.description()
            )
        } else {
            tool.description().to_owned()
        };
        Self {
            tool,
            schema,
            requires_approval,
            description,
        }
    }

    pub(crate) fn name(&self) -> &str {
        self.tool.name()
    }
}

/// A named group of tools loaded on demand. Only a small core rides every request; the long tail
/// lives in groups the model loads by calling the built-in `load_tool_group` — the group's tools
/// become callable from the next round, and stay loaded for the rest of the session. The loader's
/// description lists every group's id and summary and never changes within a session, so the
/// request prefix stays cache-stable.
pub struct ToolGroup {
    pub(crate) id: String,
    pub(crate) summary: String,
    pub(crate) instructions: Option<String>,
    pub(crate) tools: Vec<RegisteredTool>,
}

impl ToolGroup {
    /// `summary` is the loader's catalog line for the group — write it keyword-rich; discovery
    /// matches on it.
    pub fn new(id: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            summary: summary.into(),
            instructions: None,
            tools: Vec::new(),
        }
    }

    /// Usage guidance handed to the model when the group loads (in the loader's result), so a
    /// group's procedures ride the conversation only once it is needed.
    pub fn instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    pub fn tool(mut self, tool: impl Tool + 'static) -> Self {
        self.tools.push(RegisteredTool::new(Box::new(tool), false));
        self
    }

    /// A tool that runs only after the user approves it on a card.
    pub fn tool_requiring_approval(mut self, tool: impl Tool + 'static) -> Self {
        self.tools.push(RegisteredTool::new(Box::new(tool), true));
        self
    }
}

/// The tools of one turn: the always-loaded core plus the on-demand groups.
pub struct ToolSet {
    pub(crate) tools: Vec<RegisteredTool>,
    pub(crate) groups: Vec<ToolGroup>,
    pub(crate) max_tool_runtime: Duration,
}

impl Default for ToolSet {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolSet {
    pub fn new() -> Self {
        Self {
            tools: Vec::new(),
            groups: Vec::new(),
            max_tool_runtime: DEFAULT_MAX_TOOL_RUNTIME,
        }
    }

    pub fn tool(mut self, tool: impl Tool + 'static) -> Self {
        self.push(RegisteredTool::new(Box::new(tool), false));
        self
    }

    /// A tool that runs only after the user approves it on a card.
    pub fn tool_requiring_approval(mut self, tool: impl Tool + 'static) -> Self {
        self.push(RegisteredTool::new(Box::new(tool), true));
        self
    }

    pub fn group(mut self, group: ToolGroup) -> Self {
        assert!(
            self.groups.iter().all(|existing| existing.id != group.id),
            "tool group `{}` is registered twice",
            group.id
        );
        for tool in &group.tools {
            self.assert_unique(tool.name());
        }
        self.groups.push(group);
        self
    }

    /// Override the per-call runtime ceiling (see [`DEFAULT_MAX_TOOL_RUNTIME`]).
    pub fn max_tool_runtime(mut self, budget: Duration) -> Self {
        self.max_tool_runtime = budget;
        self
    }

    fn push(&mut self, tool: RegisteredTool) {
        self.assert_unique(tool.name());
        self.tools.push(tool);
    }

    fn assert_unique(&self, name: &str) {
        let taken = self
            .tools
            .iter()
            .chain(self.groups.iter().flat_map(|group| group.tools.iter()))
            .any(|tool| tool.name() == name);
        assert!(!taken, "tool `{name}` is registered twice");
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    struct Echo(&'static str);

    #[async_trait]
    impl Tool for Echo {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            "Echo the input back."
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"value": {"type": "string"}}})
        }
        fn effect(&self) -> ToolEffect {
            ToolEffect::ReadOnly
        }
        async fn call(
            &self,
            input: Value,
            _context: &ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            Ok(json!({ "echoed": input }).into())
        }
    }

    #[test]
    fn approval_tools_carry_the_notice_in_their_description() {
        let tools = ToolSet::new()
            .tool(Echo("plain"))
            .tool_requiring_approval(Echo("gated"));
        assert_eq!(tools.tools[0].description, "Echo the input back.");
        assert!(tools.tools[1].requires_approval);
        assert!(tools.tools[1].description.contains("confirmation card"));
    }

    #[test]
    #[should_panic(expected = "registered twice")]
    fn duplicate_names_are_refused_across_groups() {
        let _ = ToolSet::new()
            .tool(Echo("same"))
            .group(ToolGroup::new("extra", "More tools.").tool(Echo("same")));
    }

    #[test]
    #[should_panic(expected = "needs a name")]
    fn a_tool_needs_a_name() {
        let _ = ToolSet::new().tool(Echo(""));
    }

    #[test]
    #[should_panic(expected = "reserved")]
    fn the_loader_name_is_reserved() {
        let _ = ToolSet::new().tool(Echo(LOAD_TOOL_GROUP));
    }

    #[test]
    fn boxed_tools_are_tools() {
        let boxed: Box<dyn Tool> = Box::new(Echo("boxed"));
        let tools = ToolSet::new().tool(boxed);
        assert_eq!(tools.tools[0].name(), "boxed");
    }
}
