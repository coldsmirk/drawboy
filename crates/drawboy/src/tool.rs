//! The tool abstraction: what the assistant can *do*, implemented by the host against its live
//! state.
//!
//! Conventions:
//!
//! - **A tool never fails the turn.** [`Tool::call`] returns a [`Value`]; a failure is expressed
//!   as `{"error": …}` — a text, or an object of the host's own — so the model can read it and
//!   self-correct. Whether a result failed is decided by the presence of the top-level `error`
//!   **key** — never a substring scan.
//! - **Arguments are checked before anything acts on them.** The engine runs
//!   [`Tool::prepare_arguments`], validates against [`Tool::input_schema`], then asks
//!   [`Tool::check_arguments`] — all before an approval card is shown; a violation is answered
//!   with an error value, of the shape a failed call answers, and the tool is not called.
//! - **Every tool declares its effect** ([`Tool::effect`]) — there is no default, because the
//!   declaration decides whether an intent is durably recorded before the call runs.
//! - **Everything the model reads is English** — names, descriptions, schemas, error strings.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::engine::TurnJournal;
use crate::frame::{Frame, InteractionKind};
use crate::interact::{
    Answer, CallParks, InteractionAnswer, InteractionBroker, InteractionError, ParkSite, Question,
    park,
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

    /// Normalize the model's arguments before validation — the place for lossless compatibility
    /// shims (a renamed field, a bare string where an object is expected). Identity by default;
    /// the engine separately drops optional nulls and converts stringly scalars by the schema.
    fn prepare_arguments(&self, input: Value) -> Value {
        input
    }

    /// Refuse arguments the schema cannot judge (a rule over their content), with the reason
    /// the model reads: what stands under `error` in the call's result, a text or an object as
    /// [`Tool::call`] writes one. Runs after schema validation and before any approval card, so
    /// the user is never asked to approve a call that would be refused. Accepts by default.
    fn check_arguments(&self, input: &Value) -> Result<(), Value> {
        let _ = input;
        Ok(())
    }

    /// Execute with validated input. Failures are values (`{"error": …}`).
    async fn call(&self, input: Value, context: &ToolContext) -> Value;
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

    fn prepare_arguments(&self, input: Value) -> Value {
        (**self).prepare_arguments(input)
    }

    fn check_arguments(&self, input: &Value) -> Result<(), Value> {
        (**self).check_arguments(input)
    }

    async fn call(&self, input: Value, context: &ToolContext) -> Value {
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

    /// Ask the user questions on a card and wait for the answers. The wait is not charged against
    /// the tool's runtime budget.
    pub async fn ask(&self, questions: Vec<Question>) -> Result<Vec<Answer>, InteractionError> {
        let answer = park(
            self.park_site(),
            InteractionKind::Question,
            &self.name,
            json!({ "questions": questions }),
        )
        .await?;
        match answer {
            InteractionAnswer::Question { answers } => Ok(answers),
            InteractionAnswer::Approval(_) => {
                unreachable!("the broker delivers only answers of the parked kind")
            }
        }
    }

    pub(crate) fn park_site(&self) -> ParkSite<'_> {
        ParkSite {
            broker: &self.broker,
            journal: &*self.journal,
            frames: &self.frames,
            cancel: &self.cancel,
            parks: &self.parks,
            session_id: &self.session_id,
            tool_call_id: &self.call_id,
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
        async fn call(&self, input: Value, _context: &ToolContext) -> Value {
            json!({ "echoed": input })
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
