//! The playground's demo tools — one per behavior a scenario needs to exercise. They are
//! deliberately trivial: the point is the protocol surface (a read, an approval-gated write, a
//! failing tool, a hanging tool, a tool that emits `data` extension frames, a card tool), not a
//! real domain.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use drawboy::{Frame, Tool};
use serde_json::{Value, json};
use tokio::sync::mpsc;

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

    async fn call(&self, _input: Value) -> Value {
        json!({ "notes": self.notes.titles().into_iter().map(|title| json!({ "title": title })).collect::<Vec<_>>() })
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

    async fn call(&self, _input: Value) -> Value {
        let titles = self.notes.titles();
        let longest = titles
            .iter()
            .map(|title| title.chars().count())
            .max()
            .unwrap_or(0);
        json!({ "count": titles.len(), "longest_title_chars": longest })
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

    fn mutating(&self) -> bool {
        true
    }

    async fn call(&self, input: Value) -> Value {
        let Some(title) = input.get("title").and_then(Value::as_str) else {
            return json!({ "error": "missing required string field 'title'" });
        };
        let count = self.notes.push(title.to_owned());
        json!({ "saved": { "title": title, "count": count } })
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

    fn mutating(&self) -> bool {
        true
    }

    async fn call(&self, input: Value) -> Value {
        let target = input.get("target").and_then(Value::as_str).unwrap_or("?");
        json!({ "error": format!("remote '{target}' refused the connection (demo failure)") })
    }
}

/// A tool that never returns — the runtime's tool-runtime budget aborts the turn (tool_timeout).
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

    async fn call(&self, _input: Value) -> Value {
        std::future::pending::<()>().await;
        unreachable!("the stall tool never returns")
    }
}

/// A read tool that streams `data` extension frames while it runs — the built-in `sources`
/// convention plus a custom `metrics` type (the app registers a matching `dataRenderers` entry).
pub struct WebSearch {
    /// The turn's frame stream (the host clones it into the tool at toolset-build time).
    pub frames: mpsc::Sender<Frame>,
}

#[async_trait]
impl Tool for WebSearch {
    fn name(&self) -> &str {
        "web_search"
    }

    fn description(&self) -> &str {
        "Search the web (demo tool — emits data frames)."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
            "required": ["query"],
            "additionalProperties": false,
        })
    }

    async fn call(&self, input: Value) -> Value {
        let query = input.get("query").and_then(Value::as_str).unwrap_or("");
        // The shipped convention: a `sources` list the built-in renderer draws.
        let _ = self
            .frames
            .send(Frame::Data {
                data_type: "sources".into(),
                payload: json!([
                    { "title": "drawboy protocol", "url": "https://example.com/protocol" },
                    { "title": "drawboy design", "url": "https://example.com/design" },
                ]),
            })
            .await;
        // A host-defined type the app renders through a custom `dataRenderers` entry.
        let _ = self
            .frames
            .send(Frame::Data {
                data_type: "metrics".into(),
                payload: json!({ "latency_ms": 42, "results": 2, "query": query }),
            })
            .await;
        // A tiny wait so the data frames land visibly before the result settles.
        tokio::time::sleep(Duration::from_millis(50)).await;
        json!({ "results": 2, "query": query })
    }
}
