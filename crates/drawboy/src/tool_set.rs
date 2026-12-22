//! The tools of one turn: which there are, which are loaded on demand, and which of their calls ask
//! the user first.

use std::time::Duration;

use serde_json::Value;

use crate::schema::ArgumentSchema;
use crate::tool::{Tool, ToolEffect};

/// Default ceiling on how long one tool call may run (time parked on the user excluded). It is
/// the backstop against a hung tool holding the turn — and its session lease — forever, never the
/// working bound; raise it with [`ToolSet::max_tool_runtime`] for tools that legitimately run
/// longer.
pub const DEFAULT_MAX_TOOL_RUNTIME: Duration = Duration::from_secs(900);

/// The name of the engine's built-in group loader (see [`ToolGroup`]); reserved.
pub const LOAD_TOOL_GROUP: &str = "load_tool_group";

/// What a tool the user may be asked about says beside its own description. It is true of every
/// call, whatever the turn's policy says of one.
const MAY_ASK: &str = "A confirmation card may be shown to the user before this runs, and it runs \
                       once they approve: never ask for permission in words.";

/// One tool as the engine holds it.
pub(crate) struct RegisteredTool {
    pub(crate) tool: Box<dyn Tool>,
    pub(crate) name: String,
    pub(crate) effect: ToolEffect,
    pub(crate) schema: ArgumentSchema,
}

impl RegisteredTool {
    fn new(tool: Box<dyn Tool>) -> Result<Self, ToolSetError> {
        let name = tool.name().to_owned();
        if name.is_empty() {
            return Err(ToolSetError::Unnamed);
        }
        if name == LOAD_TOOL_GROUP {
            return Err(ToolSetError::ReservedName(name));
        }
        match ArgumentSchema::compile(tool.input_schema()) {
            Ok(schema) => Ok(Self {
                effect: tool.effect(),
                tool,
                name,
                schema,
            }),
            Err(problem) => Err(ToolSetError::InvalidSchema {
                tool: name,
                problem,
            }),
        }
    }
}

/// Why a [`ToolSet`] cannot serve a turn.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ToolSetError {
    #[error("a tool has no name")]
    Unnamed,
    #[error("the tool name '{0}' is reserved")]
    ReservedName(String),
    #[error("two tools are named '{0}'")]
    DuplicateTool(String),
    #[error("the input schema of the tool '{tool}' is invalid: {problem}")]
    InvalidSchema { tool: String, problem: String },
    #[error("two tool groups have the id '{0}'")]
    DuplicateGroup(String),
}

/// A call as the model made it, before it runs: what a turn's approval policy judges.
#[derive(Clone, Copy, Debug)]
pub struct ToolCall<'a> {
    pub(crate) name: &'a str,
    pub(crate) input: &'a Value,
    pub(crate) effect: ToolEffect,
}

impl ToolCall<'_> {
    /// The tool's name.
    pub fn name(&self) -> &str {
        self.name
    }

    /// The input the call would run with: prepared, repaired by its schema, and accepted by its
    /// tool.
    pub fn input(&self) -> &Value {
        self.input
    }

    /// The tool's declared effect.
    pub fn effect(&self) -> ToolEffect {
        self.effect
    }
}

/// Whether a call asks the user before it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    /// The call waits on a card, and runs once the user approves it.
    Required,
    NotRequired,
}

impl Approval {
    /// The default: a call that changes state asks, one that only reads does not.
    pub fn by_effect(call: &ToolCall<'_>) -> Self {
        match call.effect {
            ToolEffect::Mutating => Approval::Required,
            ToolEffect::ReadOnly => Approval::NotRequired,
        }
    }
}

type ApprovalPolicy = dyn Fn(&ToolCall<'_>) -> Approval + Send + Sync;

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
    /// The first tool that could not join, and why.
    fault: Option<ToolSetError>,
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
            fault: None,
        }
    }

    /// Usage guidance handed to the model when the group loads (in the loader's result), so a
    /// group's procedures ride the conversation only once it is needed.
    pub fn instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Add a tool. One that cannot serve is left out, and the set the group joins says why
    /// ([`ToolSet::check`]).
    pub fn tool(mut self, tool: impl Tool + 'static) -> Self {
        match RegisteredTool::new(Box::new(tool)) {
            Ok(tool) => self.tools.push(tool),
            Err(fault) => {
                self.fault.get_or_insert(fault);
            }
        }
        self
    }
}

/// The tools of one turn: the always-loaded core plus the on-demand groups.
///
/// A set is built from data as readily as from code (an MCP server's tools), so nothing about a
/// tool panics: one that cannot serve is left out, and the first fault stays with the set for
/// [`Self::check`]. A turn is refused a set that has one.
pub struct ToolSet {
    pub(crate) tools: Vec<RegisteredTool>,
    pub(crate) groups: Vec<ToolGroup>,
    pub(crate) max_tool_runtime: Duration,
    approval: Option<Box<ApprovalPolicy>>,
    fault: Option<ToolSetError>,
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
            approval: None,
            fault: None,
        }
    }

    pub fn tool(mut self, tool: impl Tool + 'static) -> Self {
        match RegisteredTool::new(Box::new(tool)) {
            Ok(tool) if self.has(&tool.name) => self.fail(ToolSetError::DuplicateTool(tool.name)),
            Ok(tool) => self.tools.push(tool),
            Err(fault) => self.fail(fault),
        }
        self
    }

    pub fn group(mut self, mut group: ToolGroup) -> Self {
        if let Some(fault) = group.fault.take() {
            self.fail(fault);
        }
        if self.groups.iter().any(|existing| existing.id == group.id) {
            self.fail(ToolSetError::DuplicateGroup(group.id));
            return self;
        }
        let mut tools: Vec<RegisteredTool> = Vec::with_capacity(group.tools.len());
        for tool in std::mem::take(&mut group.tools) {
            if self.has(&tool.name) || tools.iter().any(|kept| kept.name == tool.name) {
                self.fail(ToolSetError::DuplicateTool(tool.name));
            } else {
                tools.push(tool);
            }
        }
        group.tools = tools;
        self.groups.push(group);
        self
    }

    /// Decide which calls ask the user first, for every tool of the set, its groups' included. The
    /// default is [`Approval::by_effect`]: a host that lets a change run unasked says so here. The
    /// policy is asked once a call's input is prepared and accepted, and waits for nothing: what it
    /// must know, the host has loaded with the turn. To refuse a call is
    /// [`Tool::check_input`]'s.
    ///
    /// ```
    /// # use drawboy::{Approval, ToolSet};
    /// # fn is_read_only(input: &serde_json::Value) -> bool { input["command"] == "ls" }
    /// let tools = ToolSet::new().approval(|call| match call.name() {
    ///     "run_command" if is_read_only(call.input()) => Approval::NotRequired,
    ///     _ => Approval::by_effect(call),
    /// });
    /// ```
    pub fn approval(
        mut self,
        policy: impl Fn(&ToolCall<'_>) -> Approval + Send + Sync + 'static,
    ) -> Self {
        self.approval = Some(Box::new(policy));
        self
    }

    /// Override the per-call runtime ceiling (see [`DEFAULT_MAX_TOOL_RUNTIME`]).
    pub fn max_tool_runtime(mut self, budget: Duration) -> Self {
        self.max_tool_runtime = budget;
        self
    }

    /// The first tool or group that could not join the set, and why — for a host that builds its
    /// tools from data and would rather leave one out than have the turn refused.
    pub fn check(&self) -> Result<(), ToolSetError> {
        self.fault.clone().map_or(Ok(()), Err)
    }

    /// The tools of the set, its groups' among them; the loader of groups is the engine's own, and
    /// none of them.
    pub fn iter(&self) -> impl Iterator<Item = &dyn Tool> {
        self.registered().map(|tool| &*tool.tool)
    }

    /// Whether a call of the tool `name` with `input` asks the user first, as the turn judges it;
    /// `None` where the set has no such tool. The turn asks with the input the call would run with:
    /// prepared, repaired by its schema, and accepted by its tool.
    ///
    /// ```
    /// # use drawboy::{Approval, AskQuestion, ToolSet};
    /// # use serde_json::json;
    /// let tools = ToolSet::new().tool(AskQuestion);
    /// let asks = tools.approval_for("ask_question", &json!({ "questions": [] }));
    /// assert_eq!(asks, Some(Approval::NotRequired));
    /// ```
    pub fn approval_for(&self, name: &str, input: &Value) -> Option<Approval> {
        let tool = self.registered().find(|tool| tool.name == name)?;
        let call = ToolCall {
            name,
            input,
            effect: tool.effect,
        };
        let Some(policy) = &self.approval else {
            return Some(Approval::by_effect(&call));
        };
        let judged = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| policy(&call)));
        // A policy that panics leaves the user to decide.
        Some(judged.unwrap_or_else(|_| {
            tracing::error!(tool = name, "the approval policy panicked; the call asks");
            Approval::Required
        }))
    }

    /// What the model reads of `tool`: its own description and, where one of its calls may ask,
    /// that it may.
    pub(crate) fn description(&self, tool: &RegisteredTool) -> String {
        let own = tool.tool.description();
        if tool.effect == ToolEffect::Mutating || self.approval.is_some() {
            format!("{own} {MAY_ASK}")
        } else {
            own.to_owned()
        }
    }

    fn has(&self, name: &str) -> bool {
        self.registered().any(|tool| tool.name == name)
    }

    fn registered(&self) -> impl Iterator<Item = &RegisteredTool> {
        self.tools
            .iter()
            .chain(self.groups.iter().flat_map(|group| group.tools.iter()))
    }

    fn fail(&mut self, fault: ToolSetError) {
        self.fault.get_or_insert(fault);
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use serde_json::json;

    use super::*;
    use crate::tool::{ToolContext, ToolError, ToolOutput};

    struct Echo {
        name: &'static str,
        effect: ToolEffect,
        schema: Value,
    }

    fn echo(name: &'static str) -> Echo {
        Echo {
            name,
            effect: ToolEffect::ReadOnly,
            schema: json!({"type": "object"}),
        }
    }

    #[async_trait]
    impl Tool for Echo {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "Echo the input back."
        }
        fn input_schema(&self) -> Value {
            self.schema.clone()
        }
        fn effect(&self) -> ToolEffect {
            self.effect
        }
        async fn call(
            &self,
            input: Value,
            _context: &ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            Ok(input.into())
        }
    }

    fn write(name: &'static str) -> Echo {
        Echo {
            effect: ToolEffect::Mutating,
            ..echo(name)
        }
    }

    #[test]
    fn a_tool_that_cannot_serve_is_left_out_and_the_first_fault_named() {
        let invalid = Echo {
            schema: json!({"type": 7}),
            ..echo("broken")
        };
        let duplicate = || ToolSetError::DuplicateTool("same".into());
        for (set, fault) in [
            (ToolSet::new().tool(echo("")), ToolSetError::Unnamed),
            (
                ToolSet::new().tool(echo(LOAD_TOOL_GROUP)).tool(echo("")),
                ToolSetError::ReservedName(LOAD_TOOL_GROUP.into()),
            ),
            (
                ToolSet::new().tool(echo("same")).tool(echo("same")),
                duplicate(),
            ),
            (
                ToolSet::new()
                    .tool(echo("same"))
                    .group(ToolGroup::new("extra", "More.").tool(echo("same"))),
                duplicate(),
            ),
            (
                ToolSet::new().group(
                    ToolGroup::new("a", "One.")
                        .tool(echo("same"))
                        .tool(echo("same")),
                ),
                duplicate(),
            ),
            (
                ToolSet::new()
                    .group(ToolGroup::new("a", "One."))
                    .group(ToolGroup::new("a", "Two.")),
                ToolSetError::DuplicateGroup("a".into()),
            ),
        ] {
            assert_eq!(set.check(), Err(fault));
        }
        let set = ToolSet::new()
            .group(ToolGroup::new("extra", "More.").tool(invalid))
            .tool(echo("fine"));
        assert!(matches!(
            set.check(),
            Err(ToolSetError::InvalidSchema { tool, .. }) if tool == "broken"
        ));
        assert_eq!(set.tools.len(), 1);
        assert_eq!(ToolSet::new().tool(echo("fine")).check(), Ok(()));
    }

    #[test]
    fn a_change_asks_and_a_read_does_not_unless_the_host_says_otherwise() {
        let set = || ToolSet::new().tool(echo("read")).tool(write("save"));
        let asks = |set: &ToolSet, name| {
            set.approval_for(name, &json!({ "path": "/tmp" })) == Some(Approval::Required)
        };
        assert!(asks(&set(), "save"));
        assert!(!asks(&set(), "read"));

        let policy = set()
            .group(ToolGroup::new("more", "More.").tool(write("delete")))
            .approval(|call| match call.name() {
                "save" if call.input()["path"] == "/tmp" => Approval::NotRequired,
                "read" => Approval::Required,
                _ => Approval::by_effect(call),
            });
        assert!(!asks(&policy, "save"));
        assert!(asks(&policy, "read"));
        assert!(asks(&policy, "delete"), "a group's tool is judged as well");
        assert_eq!(policy.approval_for("missing", &json!({})), None);

        let broken = set().approval(|_| panic!("a host bug"));
        assert!(asks(&broken, "read"));
    }

    #[test]
    fn a_set_gives_its_tools_its_groups_among_them() {
        let set = ToolSet::new()
            .tool(echo("read"))
            .group(ToolGroup::new("more", "More.").tool(write("delete")));
        let changing: Vec<&str> = set
            .iter()
            .filter(|tool| tool.effect() == ToolEffect::Mutating)
            .map(Tool::name)
            .collect();
        assert_eq!(set.iter().count(), 2);
        assert_eq!(changing, ["delete"]);
    }

    #[test]
    fn a_tool_that_may_ask_says_so_and_no_other() {
        let says = |set: &ToolSet| -> Vec<bool> {
            set.tools
                .iter()
                .map(|tool| set.description(tool).contains("confirmation card"))
                .collect()
        };
        let set = || ToolSet::new().tool(echo("read")).tool(write("save"));
        assert_eq!(says(&set()), [false, true]);
        let never = set().approval(|_| Approval::NotRequired);
        assert_eq!(says(&never), [true, true]);
    }

    #[test]
    fn a_tool_behind_a_pointer_is_a_tool() {
        let boxed: Box<dyn Tool> = Box::new(echo("boxed"));
        let shared: std::sync::Arc<dyn Tool> = std::sync::Arc::new(echo("shared"));
        let set = ToolSet::new().tool(boxed).tool(shared);
        assert_eq!(set.check(), Ok(()));
        assert_eq!(set.tools[1].name, "shared");
    }
}
