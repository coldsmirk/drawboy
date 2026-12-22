//! What the runtime's tests stand on: a host that takes notes, and a deployment whose replicas
//! share in-memory stores.

#![allow(dead_code)] // Each test binary uses its own part of it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use drawboy::mock::{ScriptedResponse, finish_chunk_with_usage, sse, text_chunk, tool_call_parts};
use drawboy::{
    Approval, FinishReason, Frame, InteractionAnswer, ModelConfig, Tool, ToolContext, ToolEffect,
    ToolError, ToolOutput, ToolSet, Verdict,
};
use drawboy_host::in_memory::{
    InMemoryMemoryStore, InMemoryProviderStore, InMemoryRelay, InMemorySessionStore, InMemoryUsage,
};
use drawboy_host::{
    Assistant, ChatRequest, Host, HostRefusal, LeaseConfig, Models, Principal, Remember,
    TurnContext, TurnSetup, TurnStream,
};
use futures::StreamExt;
use serde_json::{Value, json};

/// `save_note`: counts its runs.
pub struct SaveNote(pub Arc<AtomicUsize>);

#[async_trait]
impl Tool for SaveNote {
    fn name(&self) -> &str {
        "save_note"
    }

    fn description(&self) -> &str {
        "Save a note."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "id": { "type": "integer" }, "title": { "type": "string" } } })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "saved": true, "title": input["title"] }).into())
    }
}

/// Takes notes, asking before each, and remembers unasked where the assistant keeps memory.
pub struct NotesHost(pub Arc<AtomicUsize>);

#[async_trait]
impl Host for NotesHost {
    async fn prepare(&self, turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        let mut tools = ToolSet::new()
            .tool(SaveNote(self.0.clone()))
            .approval(|call| match call.name() {
                Remember::NAME => Approval::NotRequired,
                _ => Approval::by_effect(call),
            });
        if let Some(memory) = turn.memory_tools() {
            tools = tools.tool(memory.remember());
        }
        Ok(TurnSetup::new("You take notes.").with_tools(tools))
    }
}

/// One deployment's shared state; each [`Deployment::replica`] is an assistant on it.
#[derive(Clone, Default)]
pub struct Deployment {
    pub sessions: InMemorySessionStore,
    pub providers: InMemoryProviderStore,
    pub memories: InMemoryMemoryStore,
    pub relay: InMemoryRelay,
    pub usage: InMemoryUsage,
    pub saves: Arc<AtomicUsize>,
}

impl Deployment {
    pub fn replica(&self, config: &ModelConfig) -> Assistant {
        self.replica_with(config, LeaseConfig::default())
    }

    pub fn replica_with(&self, config: &ModelConfig, lease: LeaseConfig) -> Assistant {
        Assistant::builder(
            NotesHost(self.saves.clone()),
            self.sessions.clone(),
            Models::managed(self.providers.clone()).with_seed(config.clone()),
        )
        .memory(self.memories.clone())
        .relay(self.relay.clone())
        .usage(self.usage.clone())
        .lease(lease)
        .build()
    }

    pub fn saves(&self) -> usize {
        self.saves.load(Ordering::SeqCst)
    }
}

pub fn alice() -> Principal {
    Principal::new("alice")
}

pub fn say(text: &str) -> ChatRequest {
    ChatRequest::new(text)
}

pub fn say_in(session_id: &str, text: &str) -> ChatRequest {
    let mut request = say(text);
    request.session_id = Some(session_id.to_owned());
    request
}

pub fn reply(text: &str) -> ScriptedResponse {
    sse(&[text_chunk(text), finish_chunk_with_usage("stop", 100, 5)])
}

pub fn save_call() -> ScriptedResponse {
    sse(&[
        tool_call_parts(
            0,
            Some("c1"),
            Some("save_note"),
            r#"{"id":7,"title":"Hello"}"#,
        ),
        finish_chunk_with_usage("tool_calls", 100, 5),
    ])
}

pub async fn drain(mut stream: TurnStream) -> Vec<Frame> {
    let mut frames = Vec::new();
    while let Some(frame) = stream.next().await {
        frames.push(frame);
    }
    frames
}

pub async fn converse(assistant: &Assistant, request: ChatRequest) -> Vec<Frame> {
    drain(
        assistant
            .start_turn(&alice(), request)
            .await
            .expect("the turn starts"),
    )
    .await
}

pub fn session_of(frames: &[Frame]) -> String {
    match frames.first() {
        Some(Frame::TurnStart { session_id, .. }) => session_id.clone(),
        other => panic!("a turn opens with turn_start, got {other:?}"),
    }
}

pub fn message_of(frames: &[Frame]) -> String {
    match frames.first() {
        Some(Frame::TurnStart { message_id, .. }) => message_id.clone(),
        other => panic!("a turn opens with turn_start, got {other:?}"),
    }
}

pub fn finish_of(frames: &[Frame]) -> FinishReason {
    match frames.last() {
        Some(Frame::Finish { reason }) => *reason,
        other => panic!("a turn closes with finish, got {other:?}"),
    }
}

/// A turn parked on its approval card: the card's id, and the rest of its frames once it ends.
pub struct Parked {
    pub session_id: String,
    pub message_id: String,
    pub card: String,
    pub rest: tokio::task::JoinHandle<Vec<Frame>>,
}

pub async fn until_card(assistant: &Assistant, request: ChatRequest) -> Parked {
    let mut stream = assistant
        .start_turn(&alice(), request)
        .await
        .expect("the turn starts");
    let mut frames = Vec::new();
    loop {
        let frame = stream.next().await.expect("the turn parks on a card");
        let card = match &frame {
            Frame::InteractionRequest { interaction, .. } => Some(interaction.id().to_owned()),
            _ => None,
        };
        frames.push(frame);
        if let Some(card) = card {
            let session_id = session_of(&frames);
            let message_id = message_of(&frames);
            let rest = tokio::spawn(async move {
                while let Some(frame) = stream.next().await {
                    frames.push(frame);
                }
                frames
            });
            return Parked {
                session_id,
                message_id,
                card,
                rest,
            };
        }
    }
}

pub fn approve() -> InteractionAnswer {
    InteractionAnswer::Approval(Verdict::Approved)
}
