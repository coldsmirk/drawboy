//! The playground's demo tools — one per behavior a scenario needs to exercise. They are
//! deliberately trivial: the point is the protocol surface (a read, an approval-gated write, a
//! failing tool, a hanging tool, a tool that emits `data` extension frames, a card tool), not a
//! real domain.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use drawboy::{Tool, ToolContext, ToolEffect, ToolError, ToolImage, ToolOutput, async_trait};
use serde_json::{Value, json};

/// A tiny shared notes store so the read/write tools have something real to move.
#[derive(Clone, Default)]
pub struct Notes {
    entries: Arc<Mutex<Vec<String>>>,
}

impl Notes {
    fn titles(&self) -> Vec<String> {
        self.entries.lock().expect("notes lock poisoned").clone()
    }

    fn push(&self, title: String) -> usize {
        let mut entries = self.entries.lock().expect("notes lock poisoned");
        entries.push(title);
        entries.len()
    }
}

pub struct ListNotes {
    pub notes: Notes,
}

#[async_trait]
impl Tool for ListNotes {
    fn name(&self) -> &str {
        "list_notes"
    }

    fn description(&self) -> &str {
        "List saved note titles."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        Ok(json!({ "notes": self.notes.titles().into_iter().map(|title| json!({ "title": title })).collect::<Vec<_>>() }).into())
    }
}

/// Finds notes by a word of their title, taking the moment a real search takes — so what the call is
/// doing can be read while it runs.
pub struct FindNotes {
    pub notes: Notes,
}

#[async_trait]
impl Tool for FindNotes {
    fn name(&self) -> &str {
        "find_notes"
    }

    fn description(&self) -> &str {
        "Find saved notes whose title holds the query."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
            "required": ["query"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        tokio::time::sleep(Duration::from_millis(900)).await;
        let query = input["query"].as_str().unwrap_or_default();
        let found: Vec<Value> = self
            .notes
            .titles()
            .into_iter()
            .filter(|title| title.contains(query))
            .map(|title| json!({ "title": title }))
            .collect();
        Ok(json!({ "notes": found }).into())
    }
}

pub struct NoteStats {
    pub notes: Notes,
}

#[async_trait]
impl Tool for NoteStats {
    fn name(&self) -> &str {
        "note_stats"
    }

    fn description(&self) -> &str {
        "Summary statistics over the saved notes."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        let titles = self.notes.titles();
        let longest = titles
            .iter()
            .map(|title| title.chars().count())
            .max()
            .unwrap_or(0);
        Ok(json!({ "count": titles.len(), "longest_title_chars": longest }).into())
    }
}

pub struct SaveNote {
    pub notes: Notes,
}

#[async_trait]
impl Tool for SaveNote {
    fn name(&self) -> &str {
        "save_note"
    }

    fn description(&self) -> &str {
        "Save one note with the given title."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "title": { "type": "string" } },
            "required": ["title"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        // The arguments were validated against the schema.
        let title = input["title"].as_str().unwrap_or_default();
        let count = self.notes.push(title.to_owned());
        Ok(json!({ "saved": { "title": title, "count": count } }).into())
    }
}

/// A mutating tool that always fails after approval — the `output_error` path.
pub struct SyncRemote;

#[async_trait]
impl Tool for SyncRemote {
    fn name(&self) -> &str {
        "sync_remote"
    }

    fn description(&self) -> &str {
        "Sync notes to a remote target (demo tool — always reports a failure)."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "target": { "type": "string" } },
            "required": ["target"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        let target = input["target"].as_str().unwrap_or("?");
        Err(format!("remote '{target}' refused the connection (demo failure)").into())
    }
}

/// A state-changing tool that never returns: its overrun leaves the effect unknown, so the runtime
/// stops the turn (`abort: tool_timeout`). (A read-only overrun is just a failed call.)
pub struct Stall;

#[async_trait]
impl Tool for Stall {
    fn name(&self) -> &str {
        "stall"
    }

    fn description(&self) -> &str {
        "A tool that hangs (demo tool — exercises the tool-timeout abort path)."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        std::future::pending::<()>().await;
        unreachable!("the stall tool never returns")
    }
}

/// A read tool that answers with an image beside its value: the model sees it, and the call's line
/// opens onto it.
pub struct DrawNotes;

#[async_trait]
impl Tool for DrawNotes {
    fn name(&self) -> &str {
        "draw_notes"
    }

    fn description(&self) -> &str {
        "Draw how many notes were written each month (demo tool — answers with an image)."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        let chart = ToolImage::new(include_bytes!("notes-by-month.png"))
            .map_err(|error| error.to_string())?;
        Ok(ToolOutput::new(json!({ "months": 6 })).with_image(chart))
    }
}

/// A read tool that emits `data` parts while it runs — the built-in `sources` convention plus a
/// custom `metrics` type (the app registers a matching `dataRenderers` entry).
pub struct WebSearch;

#[async_trait]
impl Tool for WebSearch {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web (demo tool — emits data parts)."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
            "required": ["query"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn call(&self, input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        let query = input["query"].as_str().unwrap_or_default();
        // The shipped convention: a `sources` list the built-in renderer draws.
        context
            .emit_data(
                "sources",
                json!([
                    { "title": "drawboy protocol", "url": "https://example.com/protocol" },
                    { "title": "drawboy design", "url": "https://example.com/design" },
                ]),
            )
            .await;
        // A host-defined type the app renders through a custom `dataRenderers` entry.
        context
            .emit_data(
                "metrics",
                json!({ "latency_ms": 42, "results": 2, "query": query }),
            )
            .await;
        // A tiny wait so the data parts land visibly before the result settles.
        tokio::time::sleep(Duration::from_millis(50)).await;
        Ok(json!({ "results": 2, "query": query }).into())
    }
}
