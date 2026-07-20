//! The tool abstraction: what the assistant can *do*, implemented by the host against its live
//! state and adapted onto rig's dynamic tool interface here.
//!
//! The crate keeps its own small [`Tool`] trait (name/description/schema/`Value → Value`) rather
//! than exposing rig's: host tool implementations stay framework-free, and the adapter below is
//! the single place the rig contract is spoken. Two conventions:
//!
//! - **A tool never fails the turn.** `call` returns a [`Value`]; a failure is expressed as
//!   `{"error": "..."}` so the model can read it and self-correct, rather than the round
//!   breaking. Whether a result failed is decided by the presence of the top-level `error`
//!   **key** (never a substring scan — legitimate data can contain the word).
//! - **Everything the model reads is English** — names, descriptions, schemas, error strings —
//!   for cross-model instruction-following reliability; user-facing copy belongs to the UI
//!   layer and the [`crate::Lexicon`].

use std::time::Duration;

use async_trait::async_trait;
use rig::completion::ToolDefinition;
use rig::tool::{ToolDyn, ToolError};
use rig::wasm_compat::WasmBoxedFuture;
use serde_json::{Value, json};

use crate::interact::{ExecutionCursor, InteractionContext, InteractionPauses};
use crate::lazy::{ActivatedGroups, ActivationSink, GroupRecoveryHook, LoadToolGroup, ToolGroup};

/// Default ceiling on how long one pending tool call may actively EXECUTE while holding the
/// turn's stream poll (rig executes the call inside that poll). Time parked on an interaction
/// card is excluded via [`InteractionPauses`] (a human decision has no deadline; the park
/// self-cancels on disconnect), so this expiry is purely the backstop against a hung tool
/// renewing the session lease forever — never the working bound. Raise it via
/// [`ToolSet::with_max_tool_runtime`] when registering a tool that legitimately runs longer.
const DEFAULT_MAX_TOOL_RUNTIME: Duration = Duration::from_secs(900);

/// One capability exposed to the model.
#[async_trait]
pub trait Tool: Send + Sync {
    /// The tool's wire name (snake_case, stable — it appears in persisted histories).
    fn name(&self) -> &str;
    /// What the model reads to decide when to call it. Be prescriptive about *when*, not just
    /// what (tool triggering rewards explicit trigger conditions).
    fn description(&self) -> &str;
    /// JSON Schema of the tool's input object.
    fn input_schema(&self) -> Value;
    /// Whether this tool performs an external mutation. The turn loop writes a durable intent
    /// checkpoint before such a tool executes and refuses to run it when the write cannot land —
    /// the audit invariant: a side effect must never outrun its record. Read-only tools keep the
    /// default and skip the extra write.
    fn mutating(&self) -> bool {
        false
    }
    /// Execute. Failures are values (`{"error": "..."}`), never panics or Err — there is no Err.
    async fn call(&self, input: Value) -> Value;
}

/// The registered tool collection for a turn: the always-loaded tools, plus (optionally) the
/// deferred groups behind the `load_tool_group` meta tool (see [`crate::lazy`]).
pub struct ToolSet {
    tools: Vec<Box<dyn Tool>>,
    deferred_groups: Vec<ToolGroup>,
    activated_groups: ActivatedGroups,
    /// Whether the grouping mechanism is in use — set by [`Self::with_deferred_groups`], even
    /// when the deferred vec is empty (every group already sticky). It drives both the
    /// `load_tool_group` meta-tool registration and the invalid-tool-call recovery hook, so
    /// an all-sticky session still exposes the meta tool the prompt references and still
    /// recovers from a stray unloaded-tool call.
    grouping: bool,
    max_tool_runtime: Duration,
    interaction_pauses: InteractionPauses,
    execution_cursor: ExecutionCursor,
}

impl Default for ToolSet {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl ToolSet {
    pub fn new(tools: Vec<Box<dyn Tool>>) -> Self {
        Self {
            tools,
            deferred_groups: Vec::new(),
            activated_groups: ActivatedGroups::new(),
            grouping: false,
            max_tool_runtime: DEFAULT_MAX_TOOL_RUNTIME,
            interaction_pauses: InteractionPauses::new(),
            execution_cursor: ExecutionCursor::new(),
        }
    }

    /// Attach the deferred long tail: `groups` load on demand through the `load_tool_group`
    /// meta tool; `activated` is the turn's shared activation set — seeded by the host with the
    /// session's sticky groups, extended on load, read back at commit. Group tools must arrive
    /// approval-wrapped where they mutate, exactly like the always-loaded ones. Calling this
    /// turns grouping on even if `groups` is empty (all groups already sticky), so the meta
    /// tool and the recovery hook stay present.
    pub fn with_deferred_groups(
        mut self,
        groups: Vec<ToolGroup>,
        activated: ActivatedGroups,
    ) -> Self {
        self.deferred_groups = groups;
        self.activated_groups = activated;
        self.grouping = true;
        self
    }

    /// Override the pending-call poll budget. It must exceed every registered tool's own
    /// internal budget — the tools' budgets bound the normal case, this ceiling only catches a
    /// hung tool (interaction-card waits are excluded via the pause clock) — so raise it when
    /// registering a tool that may legitimately run longer than the 900s default.
    pub fn with_max_tool_runtime(mut self, budget: Duration) -> Self {
        self.max_tool_runtime = budget;
        self
    }

    /// Attach the turn's interaction machinery — the SAME pause clock and execution cursor the
    /// set's interaction tools hold (`AskQuestion` / `RequiresApproval` park under the clock;
    /// the cursor names the executing call). A set containing interaction tools built around a
    /// different [`InteractionContext`] would charge the user's thinking time against the
    /// executing tool and mis-bind cards to calls.
    pub fn with_interaction_context(mut self, context: &InteractionContext) -> Self {
        self.interaction_pauses = context.pauses.clone();
        self.execution_cursor = context.cursor.clone();
        self
    }

    /// The pending-call poll budget the turn loop applies while a tool call is in flight.
    pub(crate) fn max_tool_runtime(&self) -> Duration {
        self.max_tool_runtime
    }

    /// The turn's interaction pause clock (see [`Self::with_interaction_context`]).
    pub(crate) fn interaction_pauses(&self) -> InteractionPauses {
        self.interaction_pauses.clone()
    }

    /// The turn's executing-call cursor (see [`Self::with_interaction_context`]).
    pub(crate) fn execution_cursor(&self) -> ExecutionCursor {
        self.execution_cursor.clone()
    }

    /// Adapt the set onto rig's dynamic tool interface, for `AgentBuilder::tools`: every
    /// always-loaded tool, plus — whenever grouping is in use — the `load_tool_group` meta
    /// tool. Returns the [`RigActivation`] the turn loop needs when grouping is on: the
    /// [`ActivationSink`] to fill with the built agent's `ToolServerHandle` before the stream
    /// is polled, and the [`GroupRecoveryHook`] to attach so a stray call to an unloaded tool
    /// becomes recoverable feedback instead of a turn-fatal error. `None` when the set has no
    /// groups at all (a plain tool set — tests, embeddings).
    pub(crate) fn into_rig_tools(self) -> (Vec<Box<dyn ToolDyn>>, Option<RigActivation>) {
        let mut rig_tools: Vec<Box<dyn ToolDyn>> =
            self.tools.into_iter().map(into_rig_tool).collect();
        if !self.grouping {
            return (rig_tools, None);
        }
        // The recovery hook's per-tool feedback: name every deferred group's tool → "load this
        // group first". Tools already loaded (sticky, in `tools` above) never hit the invalid
        // path, so they need no entry; an unknown name falls back to the hook's generic message.
        let mut feedback = std::collections::HashMap::new();
        for group in &self.deferred_groups {
            for tool in &group.tools {
                feedback.insert(
                    tool.name().to_owned(),
                    format!(
                        "'{}' belongs to the '{}' tool group, which is not loaded yet. Call \
                         load_tool_group with group \"{}\" first, then call it.",
                        tool.name(),
                        group.id,
                        group.id
                    ),
                );
            }
        }
        let sink = ActivationSink::default();
        rig_tools.push(into_rig_tool(Box::new(LoadToolGroup::new(
            self.deferred_groups,
            self.activated_groups,
            sink.clone(),
        ))));
        (
            rig_tools,
            Some(RigActivation {
                sink,
                hook: GroupRecoveryHook::new(feedback),
            }),
        )
    }

    /// The names of the tools whose [`Tool::mutating`] is true — across the always-loaded set
    /// AND every deferred group (a deferred mutation is still a mutation: its intent checkpoint
    /// must fire whenever it executes, however it got loaded). Captured before
    /// [`Self::into_rig_tools`] consumes the set.
    pub(crate) fn mutating_tool_names(&self) -> std::collections::HashSet<String> {
        self.tools
            .iter()
            .chain(
                self.deferred_groups
                    .iter()
                    .flat_map(|group| group.tools.iter()),
            )
            .filter(|tool| tool.mutating())
            .map(|tool| tool.name().to_owned())
            .collect()
    }
}

/// What the turn loop needs to wire deferred loading onto the built rig agent (see
/// [`ToolSet::into_rig_tools`]): the sink to hand the agent's tool-server handle, and the
/// recovery hook to attach so an unloaded-tool call retries instead of killing the turn.
pub(crate) struct RigActivation {
    pub(crate) sink: ActivationSink,
    pub(crate) hook: GroupRecoveryHook,
}

/// One [`Tool`] adapted and boxed for `AgentBuilder::tools`.
pub(crate) fn into_rig_tool(tool: Box<dyn Tool>) -> Box<dyn ToolDyn> {
    Box::new(RigTool::new(tool))
}

/// The adapter: one [`Tool`] as a rig [`ToolDyn`]. Implemented directly on the dyn interface
/// (not `rig::tool::Tool`) because that trait keys dispatch on a per-type `const NAME`, which
/// cannot express a runtime tool set. Crate-visible as a *concrete* type because
/// `ToolServerHandle::add_tool` takes `impl ToolDyn` by value (a `Box<dyn ToolDyn>` does not
/// itself implement the trait) — the mid-turn group activation ([`crate::lazy`]) hands it in
/// unboxed.
pub(crate) struct RigTool(Box<dyn Tool>);

impl RigTool {
    pub(crate) fn new(tool: Box<dyn Tool>) -> Self {
        Self(tool)
    }
}

impl ToolDyn for RigTool {
    fn name(&self) -> String {
        self.0.name().to_owned()
    }

    fn definition<'a>(&'a self, _prompt: String) -> WasmBoxedFuture<'a, ToolDefinition> {
        Box::pin(async move {
            ToolDefinition {
                name: self.0.name().to_owned(),
                description: self.0.description().to_owned(),
                parameters: self.0.input_schema(),
            }
        })
    }

    fn call<'a>(&'a self, args: String) -> WasmBoxedFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            // Models frequently send "" or "null" for tools whose arguments are all optional;
            // a malformed argument string is information for the model, not a broken turn.
            let input = if args.trim().is_empty() || args.trim() == "null" {
                json!({})
            } else {
                match serde_json::from_str::<Value>(&args) {
                    Ok(value) => value,
                    Err(error) => {
                        return Ok(
                            json!({ "error": format!("tool arguments are not valid JSON: {error}") })
                                .to_string(),
                        );
                    }
                }
            };
            Ok(self.0.call(input).await.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    #[async_trait]
    impl Tool for Echo {
        fn name(&self) -> &str {
            "echo"
        }
        fn description(&self) -> &str {
            "Echo the input back."
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {"value": {"type": "string"}}})
        }
        async fn call(&self, input: Value) -> Value {
            json!({ "echoed": input })
        }
    }

    #[tokio::test]
    async fn adapter_exposes_name_definition_and_call() {
        let (tools, sink) = ToolSet::new(vec![Box::new(Echo)]).into_rig_tools();
        assert!(sink.is_none(), "no deferred groups, no sink");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name(), "echo");

        let definition = tools[0].definition(String::new()).await;
        assert_eq!(definition.name, "echo");
        assert_eq!(definition.parameters["type"], json!("object"));

        let result = tools[0].call("{\"value\":\"你好\"}".into()).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap(),
            json!({ "echoed": { "value": "你好" } })
        );
    }

    #[tokio::test]
    async fn empty_and_malformed_args_are_absorbed_not_fatal() {
        let (tools, _) = ToolSet::new(vec![Box::new(Echo)]).into_rig_tools();

        let empty = tools[0].call(String::new()).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&empty).unwrap(),
            json!({ "echoed": {} })
        );

        let broken = tools[0].call("{not json".into()).await.unwrap();
        let value = serde_json::from_str::<Value>(&broken).unwrap();
        assert!(value.get("error").is_some(), "got: {value}");
    }
}
