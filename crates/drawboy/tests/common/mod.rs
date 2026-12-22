//! A host for the integration tests: drives one turn against a configured provider the way the
//! host kit does — `turn_start` before the engine's frames, `finish` after the commit — while a
//! scripted client reads the stream and answers its cards.

#![allow(dead_code, reason = "each test crate uses its own subset of the host")]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use drawboy::{
    AssistantConfig, CancelReason, Entry, Frame, FrameSink, History, InteractionAnswer,
    InteractionBroker, NoJournal, Resolution, RetryPolicy, SharedHttpClient, SummaryDirectives,
    Tool, ToolContext, ToolEffect, ToolError, ToolOutput, ToolSet, Transport, TurnCancel,
    TurnChannels, TurnJournal, TurnOutcome, TurnPolicy, TurnRequest, UiMessage, UserContent,
    UserEntry, derive_ui_messages, run_turn,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub const SESSION: &str = "11111111-1111-1111-1111-111111111111";
pub const MESSAGE: &str = "22222222-2222-2222-2222-222222222222";

/// One turn's setup.
pub struct Script {
    pub tools: ToolSet,
    pub history: History,
    pub policy: TurnPolicy,
    pub text: String,
    /// Answers the interaction cards, in order; the last one answers every card after it.
    pub answers: Vec<InteractionAnswer>,
    /// Cancels the turn at the first frame that matches.
    pub cancel_at: Option<fn(&Frame) -> bool>,
    pub journal: Arc<dyn TurnJournal>,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            tools: ToolSet::new(),
            history: History::default(),
            policy: TurnPolicy {
                retry: RetryPolicy {
                    max_attempts: 3,
                    base_delay: Duration::from_millis(5),
                    max_delay: Duration::from_secs(2),
                },
                ..TurnPolicy::default()
            },
            text: "Rename note 7 to Hello.".into(),
            answers: Vec::new(),
            cancel_at: None,
            journal: Arc::new(NoJournal),
        }
    }
}

/// A recorded turn: every frame the client saw, and what the host commits.
pub struct Recorded {
    pub frames: Vec<Frame>,
    pub outcome: TurnOutcome,
    pub first_position: u32,
}

impl Recorded {
    /// The turn as the committed entries derive it.
    pub fn messages(&self) -> Vec<UiMessage> {
        derive_ui_messages(
            &self.outcome.entries,
            self.first_position,
            &self.outcome.folds,
        )
    }

    pub fn results(&self) -> Vec<(&str, drawboy::ToolOutcome)> {
        self.outcome
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::ToolResult(result) => Some((result.name.as_str(), result.outcome)),
                _ => None,
            })
            .collect()
    }
}

/// Run one turn of `script` against `config`.
pub async fn drive(config: &AssistantConfig, script: Script) -> Recorded {
    let transport = Transport::connect(config, &SharedHttpClient::reqwest());
    let (sender, mut receiver) = mpsc::channel(1024);
    let broker = Arc::new(InteractionBroker::new());
    let cancel = TurnCancel::new();
    let first_position = script.history.length;
    let request = TurnRequest {
        session_id: SESSION.into(),
        transport,
        system: "You are a note-taking assistant.".into(),
        context_document: None,
        history: script.history,
        user: UserEntry {
            message_id: MESSAGE.into(),
            content: vec![UserContent::Text { text: script.text }],
        },
        tools: script.tools,
        active_groups: Vec::new(),
        policy: script.policy,
        directives: SummaryDirectives::default(),
    };
    let channels = TurnChannels {
        frames: FrameSink::new(sender, Duration::from_secs(5)),
        cancel: cancel.clone(),
        journal: script.journal,
        broker: broker.clone(),
    };
    let mut frames = vec![Frame::TurnStart {
        session_id: SESSION.into(),
        message_id: MESSAGE.into(),
        position: first_position,
    }];
    let turn = tokio::spawn(run_turn(request, channels));
    let mut cards = 0;
    while let Some(frame) = receiver.recv().await {
        if let Frame::InteractionRequest { interaction, .. } = &frame {
            if let Some(answer) = script.answers.get(cards).or(script.answers.last()) {
                assert_eq!(
                    broker.resolve(SESSION, interaction.id(), answer.clone()),
                    Resolution::Delivered
                );
            }
            cards += 1;
        }
        if script.cancel_at.is_some_and(|at| at(&frame)) {
            cancel.cancel(CancelReason::Cancelled);
        }
        frames.push(frame);
    }
    let outcome = turn.await.expect("a turn never panics");
    frames.push(Frame::Finish {
        reason: outcome.end.finish_reason(),
    });
    Recorded {
        frames,
        outcome,
        first_position,
    }
}

/// `get_note`: reads a note, and shows it as a data part.
pub struct GetNote;

#[async_trait]
impl Tool for GetNote {
    fn name(&self) -> &str {
        "get_note"
    }

    fn description(&self) -> &str {
        "Read one note by id."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "id": { "type": "integer" } },
            "required": ["id"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    async fn call(&self, input: Value, context: &ToolContext) -> Result<ToolOutput, ToolError> {
        let note = json!({ "id": input["id"], "title": "Old" });
        context.emit_data("note.preview", note.clone()).await;
        Ok(note.into())
    }
}

/// `save_note`: changes a note.
pub struct SaveNote;

#[async_trait]
impl Tool for SaveNote {
    fn name(&self) -> &str {
        "save_note"
    }

    fn description(&self) -> &str {
        "Save a note's title."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "integer" },
                "title": { "type": "string" },
            },
            "required": ["id", "title"],
            "additionalProperties": false,
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    /// Titles come with stray whitespace.
    fn prepare_input(&self, mut input: Value) -> Value {
        if let Some(Value::String(title)) = input.get_mut("title") {
            *title = title.trim().to_owned();
        }
        input
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        Ok(json!({ "saved": true, "id": input["id"], "title": input["title"] }).into())
    }
}

/// The note tools, saving behind an approval card.
pub fn note_tools() -> ToolSet {
    ToolSet::new()
        .tool(GetNote)
        .tool_requiring_approval(SaveNote)
}
