//! Deferred tool loading: the grouped long tail of the toolset, discovered and registered
//! on demand instead of riding every request.
//!
//! Fifty-odd tool definitions cost thousands of tokens per request before the conversation even
//! starts, and a large flat tool list measurably degrades tool *selection*. The industry answer
//! (Anthropic's Tool Search Tool, MCP progressive disclosure) is a stable core plus on-demand
//! discovery — with the discovered definitions entering the conversation *append-only*, never
//! rewriting the prompt prefix mid-turn. This module is that answer built on rig's own
//! machinery, provider-neutral because every vendor sees plain tools:
//!
//! - The host sorts tools into a small always-loaded core and named [`ToolGroup`]s.
//! - The core carries one meta tool, [`LoadToolGroup`]: the model calls it with a group id, the
//!   group's tools are pushed onto the live agent's `ToolServer`
//!   ([`rig::tool::server::ToolServerHandle::add_tool`]), and — because rig rebuilds the
//!   completion request from the server on **every round** — they are natively callable from
//!   the model's next step, with real provider-side schemas (never an `invoke_tool` indirection).
//! - Activation is **session-sticky**: the turn's [`ActivatedGroups`] set is persisted by the
//!   host at commit, and later turns pre-register those groups outright — the prompt prefix
//!   changes once per group per session, then stays byte-stable for the cache.
//!
//! The handle the meta tool pushes onto does not exist until the agent is built, and the tools
//! are built first — so the tool holds an [`ActivationSink`], a late-bound cell `run_turn`
//! fills right after `build()` and strictly before the stream is first polled.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rig::agent::{InvalidToolCallContext, InvalidToolCallHookAction, PromptHook};
use rig::completion::CompletionModel;
use rig::tool::server::ToolServerHandle;
use serde_json::{Value, json};

use crate::tool::{RigTool, Tool};

/// One deferred group: the wire id the model loads it by, a one-line summary (the meta tool's
/// catalog — write it keyword-rich, discovery matches on it), and the tools themselves,
/// already approval-wrapped by the host where they mutate.
pub struct ToolGroup {
    pub id: String,
    pub summary: String,
    pub tools: Vec<Box<dyn Tool>>,
}

/// The rig [`PromptHook`] that turns an invalid tool call into recoverable feedback instead of a
/// turn-fatal error.
///
/// rig 0.38's default (no hook) fails the whole turn the moment the model names a tool that
/// isn't registered this round (`resolve_invalid_tool_call` → `Fail` → `PromptError::UnknownToolCall`).
/// That is exactly what deferred loading provokes: an eager model calls a group's tool before —
/// or in the same assistant message as — `load_tool_group`, and the turn would die with no
/// chance to recover. This hook answers such a call with `Retry`, feeding the model a corrective
/// message (which group to load, or that a feature is off) so it self-corrects within the turn —
/// the mechanism that makes the system prompt's "load the group and retry" instruction real.
/// `feedback` maps a known-but-unavailable tool name to its specific guidance; anything else
/// gets a generic pointer at `load_tool_group` and the loaded tools.
#[derive(Clone)]
pub(crate) struct GroupRecoveryHook {
    feedback: Arc<HashMap<String, String>>,
}

impl GroupRecoveryHook {
    pub(crate) fn new(feedback: HashMap<String, String>) -> Self {
        Self {
            feedback: Arc::new(feedback),
        }
    }
}

impl<M: CompletionModel> PromptHook<M> for GroupRecoveryHook {
    fn on_invalid_tool_call(
        &self,
        context: &InvalidToolCallContext,
    ) -> impl Future<Output = InvalidToolCallHookAction> + Send {
        let message = self
            .feedback
            .get(&context.tool_name)
            .cloned()
            .unwrap_or_else(|| {
                let available = context.available_tools.join(", ");
                format!(
                    "'{}' is not an available tool right now. If it belongs to a tool group, call \
                 load_tool_group to load that group first, then call it; otherwise use one of \
                 the available tools: {available}.",
                    context.tool_name
                )
            });
        async move { InvalidToolCallHookAction::retry(message) }
    }
}

/// The set of group ids active for this session — seeded by the host from the session row
/// (sticky groups from earlier turns), extended by [`LoadToolGroup`] as the model loads more,
/// and read back by the host at commit to persist the union. Shared, because the writer (the
/// meta tool, mid-turn) and the reader (the commit) live on opposite sides of the turn.
#[derive(Clone, Default)]
pub struct ActivatedGroups(Arc<Mutex<std::collections::HashSet<String>>>);

impl ActivatedGroups {
    pub fn new() -> Self {
        Self::default()
    }

    /// Seed with the session's already-active groups (the sticky set a claim read back).
    pub fn seeded(ids: impl IntoIterator<Item = String>) -> Self {
        Self(Arc::new(Mutex::new(ids.into_iter().collect())))
    }

    /// The current set, sorted for deterministic persistence and stable json.
    pub fn snapshot(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .0
            .lock()
            .expect("activated-groups lock poisoned")
            .iter()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    fn contains(&self, id: &str) -> bool {
        self.0
            .lock()
            .expect("activated-groups lock poisoned")
            .contains(id)
    }

    fn insert(&self, id: &str) {
        self.0
            .lock()
            .expect("activated-groups lock poisoned")
            .insert(id.to_owned());
    }
}

/// The late-bound registration target: `run_turn` fills it with the built agent's
/// `ToolServerHandle` before the stream is first polled, so by the time any tool call can
/// execute the sink is always primed. Empty only when a host runs the set outside `run_turn`
/// (unit tests), where activation degrades to an error value.
#[derive(Clone, Default)]
pub(crate) struct ActivationSink(Arc<Mutex<Option<ToolServerHandle>>>);

impl ActivationSink {
    pub(crate) fn fill(&self, handle: ToolServerHandle) {
        *self.0.lock().expect("activation sink lock poisoned") = Some(handle);
    }

    fn handle(&self) -> Option<ToolServerHandle> {
        self.0
            .lock()
            .expect("activation sink lock poisoned")
            .clone()
    }
}

/// The meta tool: load one deferred group onto the running agent. Read-only from the
/// platform's point of view (registration is in-process state), so it is never
/// approval-carded; loading twice is an idempotent no-op with an explanatory result.
pub(crate) struct LoadToolGroup {
    /// Still-deferred groups; a group's tools are taken out on activation (they move into the
    /// agent's tool server).
    groups: Mutex<HashMap<String, ToolGroup>>,
    /// Every group id this build knows (deferred now or already active), for the schema enum.
    all_ids: Vec<String>,
    description: String,
    sink: ActivationSink,
    activated: ActivatedGroups,
}

impl LoadToolGroup {
    pub(crate) fn new(
        groups: Vec<ToolGroup>,
        activated: ActivatedGroups,
        sink: ActivationSink,
    ) -> Self {
        let mut all_ids: Vec<String> = groups.iter().map(|group| group.id.clone()).collect();
        all_ids.extend(activated.snapshot());
        all_ids.sort();
        all_ids.dedup();
        let catalog: String = groups
            .iter()
            .map(|group| format!("- {}: {}\n", group.id, group.summary))
            .collect();
        let description = format!(
            "Load one group of additional platform tools. Only a small core is loaded up front; \
             every other capability lives in a named group and MUST be loaded here before its \
             tools can be called. Loading is instant and idempotent, the group's tools become \
             callable from your very next step, and a loaded group stays loaded for the rest of \
             the session. Available groups:\n{catalog}"
        );
        Self {
            groups: Mutex::new(
                groups
                    .into_iter()
                    .map(|group| (group.id.clone(), group))
                    .collect(),
            ),
            all_ids,
            description,
            sink,
            activated,
        }
    }
}

#[async_trait]
impl Tool for LoadToolGroup {
    fn name(&self) -> &str {
        "load_tool_group"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "group": {
                    "type": "string",
                    "enum": self.all_ids,
                    "description": "The tool group to load.",
                },
            },
            "required": ["group"],
            "additionalProperties": false,
        })
    }

    async fn call(&self, input: Value) -> Value {
        let Some(id) = input.get("group").and_then(Value::as_str) else {
            return json!({ "error": "missing required string field 'group'" });
        };
        // The group is removed from the deferred map *before* its tools are registered below
        // (registration takes ownership of them). `add_tool` is infallible in rig 0.38, so
        // "register every tool" cannot partially fail today and no group is ever stranded; were
        // a future rig to make it fallible, a mid-group failure would need the removed group
        // put back to stay retryable (see the failure branch below).
        let exists = {
            let groups = self.groups.lock().expect("tool-group lock poisoned");
            groups.contains_key(id)
        };
        if !exists {
            if self.activated.contains(id) {
                return json!({
                    "loaded": id,
                    "note": "this group is already active; its tools are available now",
                });
            }
            return json!({
                "error": format!("unknown tool group '{id}'; available: {}", self.all_ids.join(", ")),
            });
        }
        let Some(handle) = self.sink.handle() else {
            return json!({ "error": "tool activation is unavailable in this context" });
        };
        let group = {
            let mut groups = self.groups.lock().expect("tool-group lock poisoned");
            let Some(group) = groups.remove(id) else {
                // A concurrent call won the race (tools run sequentially in practice; this is
                // belt-and-braces) — answer like the already-active branch.
                return json!({
                    "loaded": id,
                    "note": "this group is already active; its tools are available now",
                });
            };
            group
        };
        let mut names = Vec::with_capacity(group.tools.len());
        for tool in group.tools {
            names.push(tool.name().to_owned());
            if let Err(error) = handle.add_tool(RigTool::new(tool)).await {
                // Registration failing mid-group leaves the group half-loaded; report it as a
                // value (the turn survives) — the names list says exactly what did land.
                return json!({
                    "error": format!("tool group '{id}' failed to load fully: {error}; loaded so far: {}", names.join(", ")),
                });
            }
        }
        self.activated.insert(id);
        json!({
            "loaded": id,
            "tools": names,
            "note": "these tools are registered and callable from your next step",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probe;

    #[async_trait]
    impl Tool for Probe {
        fn name(&self) -> &str {
            "probe"
        }
        fn description(&self) -> &str {
            "A probe."
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object", "properties": {}})
        }
        async fn call(&self, _input: Value) -> Value {
            json!({ "ok": true })
        }
    }

    fn group() -> ToolGroup {
        ToolGroup {
            id: "probes".into(),
            summary: "Probing tools.".into(),
            tools: vec![Box::new(Probe)],
        }
    }

    #[tokio::test]
    async fn loading_registers_the_group_and_is_idempotent() {
        let activated = ActivatedGroups::new();
        let sink = ActivationSink::default();
        let handle = rig::tool::server::ToolServer::new().run();
        sink.fill(handle.clone());
        let load = LoadToolGroup::new(vec![group()], activated.clone(), sink);

        let loaded = load.call(json!({ "group": "probes" })).await;
        assert_eq!(loaded["loaded"], json!("probes"));
        assert_eq!(loaded["tools"], json!(["probe"]));
        assert_eq!(activated.snapshot(), vec!["probes".to_owned()]);
        // The tool is really on the server, callable by name.
        let result = handle.call_tool("probe", "{}").await.expect("probe runs");
        assert_eq!(result, json!({ "ok": true }).to_string());

        // A second load reports already-active instead of erroring.
        let again = load.call(json!({ "group": "probes" })).await;
        assert_eq!(again["loaded"], json!("probes"));
        assert!(again["note"].as_str().unwrap().contains("already active"));

        // Unknown ids list what exists.
        let unknown = load.call(json!({ "group": "nope" })).await;
        assert!(
            unknown["error"]
                .as_str()
                .unwrap()
                .contains("unknown tool group")
        );
    }

    #[tokio::test]
    async fn a_sticky_group_answers_already_active_without_a_deferred_entry() {
        let activated = ActivatedGroups::seeded(["probes".to_owned()]);
        let load = LoadToolGroup::new(Vec::new(), activated, ActivationSink::default());
        let again = load.call(json!({ "group": "probes" })).await;
        assert_eq!(again["loaded"], json!("probes"));
        // And the schema enum still names it, so the model's argument validates.
        assert_eq!(
            load.input_schema()["properties"]["group"]["enum"],
            json!(["probes"])
        );
    }

    #[tokio::test]
    async fn recovery_hook_maps_known_and_unknown_tools_to_retry_feedback() {
        use rig::agent::{InvalidToolCallContext, InvalidToolCallHookAction, PromptHook};
        use rig::providers::openai::CompletionModel as OpenAiModel;

        let mut feedback = HashMap::new();
        feedback.insert(
            "analyze_notes".to_owned(),
            "'analyze_notes' belongs to the 'analysis' tool group, which is not loaded yet. \
             Call load_tool_group with group \"analysis\" first, then call it."
                .to_owned(),
        );
        let hook = GroupRecoveryHook::new(feedback);

        let context = |name: &str| InvalidToolCallContext {
            tool_name: name.to_owned(),
            tool_call_id: None,
            internal_call_id: None,
            args: None,
            available_tools: vec!["list_notes".to_owned(), "load_tool_group".to_owned()],
            allowed_tools: vec!["list_notes".to_owned(), "load_tool_group".to_owned()],
            tool_choice: None,
            chat_history: Vec::new(),
            is_streaming: true,
        };

        // A known deferred tool → its specific "load this group" guidance, and always Retry
        // (never Fail) so the turn survives.
        let known = <GroupRecoveryHook as PromptHook<OpenAiModel>>::on_invalid_tool_call(
            &hook,
            &context("analyze_notes"),
        )
        .await;
        match known {
            InvalidToolCallHookAction::Retry { feedback } => {
                assert!(feedback.contains("load_tool_group"));
                assert!(feedback.contains("analysis"));
            }
            other => panic!("expected Retry, got {other:?}"),
        }
        // An unknown tool → the generic pointer, still Retry.
        let unknown = <GroupRecoveryHook as PromptHook<OpenAiModel>>::on_invalid_tool_call(
            &hook,
            &context("nonexistent_tool"),
        )
        .await;
        match unknown {
            InvalidToolCallHookAction::Retry { feedback } => {
                assert!(feedback.contains("not an available tool"));
                assert!(feedback.contains("load_tool_group"));
            }
            other => panic!("expected Retry, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_unfilled_sink_degrades_to_an_error_value() {
        let load = LoadToolGroup::new(
            vec![group()],
            ActivatedGroups::new(),
            ActivationSink::default(),
        );
        let result = load.call(json!({ "group": "probes" })).await;
        assert!(result["error"].as_str().unwrap().contains("unavailable"));
        // The group was not consumed — a later retry (sink filled) still works.
        let sink = ActivationSink::default();
        sink.fill(rig::tool::server::ToolServer::new().run());
        // (Constructing a fresh loader with the same groups would be the real path; here we
        // only assert the failed call did not eat the group.)
        let retry = load.call(json!({ "group": "probes" })).await;
        assert!(retry["error"].as_str().unwrap().contains("unavailable"));
    }
}
