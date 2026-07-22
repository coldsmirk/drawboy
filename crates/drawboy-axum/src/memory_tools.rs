//! The built-in memory tools: canonical `remember` / `forget_memory` implementations over the
//! same validation/cap core as the REST handlers (`memories`).
//!
//! The kit deliberately never auto-registers these — whether the model may write durable memory
//! is a host product decision (a poisoned page telling the model to "remember" a false fact
//! persists into every later turn), so the host grants each tool explicitly in its toolset,
//! optionally behind [`crate::TurnHandle::require_approval`]:
//!
//! ```ignore
//! ToolSet::new(vec![
//!     turn.remember_tool(),
//!     turn.require_approval(turn.forget_memory_tool()),
//! ])
//! ```
//!
//! Both tools bind to the turn's policy snapshot and host-resolved scope key (captured in
//! [`MemoryToolWiring`] when the turn starts), so what they enforce is exactly what this turn's
//! `<operator_memory>` injection reflected. The model never supplies a scope key — a scoped
//! write lands in the turn's own scope or nowhere.

use async_trait::async_trait;
use drawboy::{MemoryKind, MemoryScope, MemorySettings, Tool};
use serde_json::{Value, json};

use crate::Assistant;
use crate::memories::{MemoryWriteError, apply_memory_create};

/// What both memory tools share, captured once per turn: the assistant handle (store + host),
/// the policy snapshot the injection used, the host-resolved scope key, and the session id for
/// write provenance.
#[derive(Clone)]
pub(crate) struct MemoryToolWiring {
    pub(crate) assistant: Assistant,
    pub(crate) settings: MemorySettings,
    pub(crate) scope_key: Option<String>,
    pub(crate) session_id: String,
}

impl MemoryToolWiring {
    /// The policy gate both tools apply first: when the operator switched memory off, the tools
    /// report it instead of writing (`MemorySettings::enabled` documents this contract).
    fn disabled_error(&self) -> Option<Value> {
        (!self.settings.enabled)
            .then(|| json!({ "error": "memory is disabled by the operator; nothing was changed" }))
    }
}

/// The `remember` tool: one durable entry through [`apply_memory_create`] — the exact
/// validation + cap path `POST /memories` takes, with this session recorded as provenance.
pub(crate) struct Remember {
    wiring: MemoryToolWiring,
}

impl Remember {
    pub const NAME: &'static str = "remember";

    pub(crate) fn new(wiring: MemoryToolWiring) -> Self {
        Self { wiring }
    }
}

#[async_trait]
impl Tool for Remember {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn description(&self) -> &str {
        "Save one durable memory entry that every future conversation will see (injected as the \
         <operator_memory> block from the next turn on). Call it when the user states a lasting \
         preference, a stable fact about their environment, or when a hard-won lesson emerges — \
         never for transient task state, and never for secrets or credentials. Store the \
         distilled conclusion in one or two sentences, not a transcript."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "content": {
                    "type": "string",
                    "description": "The distilled conclusion to store, in the user's language.",
                },
                "kind": {
                    "type": "string",
                    "enum": ["fact", "preference", "lesson"],
                    "description": "preference = how the user wants things done; fact = stable knowledge about their environment; lesson = what past work taught.",
                },
                "scope": {
                    "type": "string",
                    "enum": ["platform", "scoped"],
                    "description": "platform = applies to every conversation; scoped = only this turn's active scope (workspace/application). Use scoped when the entry is meaningless outside it.",
                },
            },
            "required": ["content", "kind", "scope"],
            "additionalProperties": false,
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    async fn call(&self, input: Value) -> Value {
        if let Some(error) = self.wiring.disabled_error() {
            return error;
        }
        let Some(kind) = input
            .get("kind")
            .and_then(Value::as_str)
            .and_then(MemoryKind::parse)
        else {
            return json!({ "error": "kind must be \"fact\", \"preference\", or \"lesson\"" });
        };
        let Some(scope) = input
            .get("scope")
            .and_then(Value::as_str)
            .and_then(MemoryScope::parse)
        else {
            return json!({ "error": "scope must be \"platform\" or \"scoped\"" });
        };
        let content = input.get("content").and_then(Value::as_str).unwrap_or("");
        // The model names a scope, never a scope key — a scoped entry lands in the turn's own
        // resolved scope or nowhere (the key is the host's trust decision, not the model's).
        let scope_key = match scope {
            MemoryScope::Platform => None,
            MemoryScope::Scoped => match &self.wiring.scope_key {
                Some(key) => Some(key.clone()),
                None => {
                    return json!({
                        "error": "this turn has no active scope; use scope \"platform\" for entries that apply everywhere",
                    });
                }
            },
        };
        match apply_memory_create(
            &self.wiring.assistant,
            &self.wiring.settings,
            scope,
            scope_key,
            kind,
            content,
            Some(self.wiring.session_id.clone()),
        )
        .await
        {
            Ok(saved) => json!({
                "saved": {
                    "id": saved.id,
                    "scope": saved.scope,
                    "scope_key": saved.scope_key,
                    "kind": saved.kind,
                    "content": saved.content,
                },
            }),
            Err(MemoryWriteError::Invalid(message)) => json!({ "error": message }),
            Err(MemoryWriteError::CapExceeded { count, cap }) => json!({
                "error": format!(
                    "this scope already holds {count}/{cap} enabled entries; forget a stale one first or ask the operator to raise the cap"
                ),
            }),
            Err(MemoryWriteError::Store(error)) => {
                json!({ "error": format!("memory store error: {error}") })
            }
        }
    }
}

/// The `forget_memory` tool: soft-disables one entry by the id the `<operator_memory>` block
/// shows. Disable, never delete — removal for good is the operator's call through the
/// management API (`DELETE /memories/{id}` documents that split).
pub(crate) struct ForgetMemory {
    wiring: MemoryToolWiring,
}

impl ForgetMemory {
    pub const NAME: &'static str = "forget_memory";

    pub(crate) fn new(wiring: MemoryToolWiring) -> Self {
        Self { wiring }
    }
}

#[async_trait]
impl Tool for ForgetMemory {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn description(&self) -> &str {
        "Retire one memory entry that is wrong or obsolete, by the id shown after it in the \
         <operator_memory> block. Call it when the user contradicts a remembered entry or asks \
         you to forget something. The entry is disabled, not destroyed — the operator can \
         restore or purge it later."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": {
                    "type": "string",
                    "description": "The entry id, exactly as shown as '(id: ...)' in the <operator_memory> block.",
                },
            },
            "required": ["id"],
            "additionalProperties": false,
        })
    }

    fn mutating(&self) -> bool {
        true
    }

    async fn call(&self, input: Value) -> Value {
        if let Some(error) = self.wiring.disabled_error() {
            return error;
        }
        let Some(id) = input
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return json!({ "error": "'id' must name the entry to forget" });
        };
        let store = self.wiring.assistant.inner.memories.clone();
        let record = match store.get(id).await {
            Ok(Some(record)) => record,
            Ok(None) => return json!({ "error": "no such memory entry" }),
            Err(error) => return json!({ "error": format!("memory store error: {error}") }),
        };
        // A turn may only retire what it can see: platform entries, or its own scope's. A
        // foreign scope's entry answers exactly like a missing one — ids must not be probeable
        // across scopes.
        if record.scope == MemoryScope::Scoped.as_str()
            && record.scope_key != self.wiring.scope_key
        {
            return json!({ "error": "no such memory entry" });
        }
        if record.disabled {
            // Idempotent: re-forgetting is confirmation, not an error (double calls happen).
            return json!({ "forgotten": { "id": record.id, "content": record.content } });
        }
        match store
            .update(&record.id, &record.kind, &record.content, true)
            .await
        {
            Ok(Some(saved)) => json!({ "forgotten": { "id": saved.id, "content": saved.content } }),
            Ok(None) => json!({ "error": "no such memory entry" }),
            Err(error) => json!({ "error": format!("memory store error: {error}") }),
        }
    }
}
