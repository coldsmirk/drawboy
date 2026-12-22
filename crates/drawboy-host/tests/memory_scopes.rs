//! Memory kept by the host's own scopes: a turn reads and writes the global entries and those of
//! its scope, and no key the host does not know names one.

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use drawboy::mock::{
    MockProvider, ScriptedResponse, finish_chunk_with_usage, sse, start_mock, tool_call_parts,
};
use drawboy::{MemoryKind, MemoryScope};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemorySessionStore};
use drawboy_host::{
    Assistant, ChatRequest, HostContext, HostRefusal, HostRefusalKind, MemoryDraft, MemoryError,
    MemoryScopes, TurnContext, TurnRefusal,
};

use common::{NotesHost, alice, converse, reply, say};

/// The folder a request came in on, as the host's middleware established it.
struct Folder(&'static str);

/// One scope a folder; the folder `broken` cannot be read.
struct Folders;

impl Folders {
    fn read(folder: &str) -> Result<(), HostRefusal> {
        match folder {
            "work" | "home" => Ok(()),
            "broken" => Err(std::io::Error::other("the folders' table is locked"))?,
            _ => Err(HostRefusal::invalid(
                "no_such_folder",
                format!("There is no folder {folder}."),
            )),
        }
    }
}

#[async_trait]
impl MemoryScopes for Folders {
    async fn scope_of(&self, turn: &TurnContext) -> Result<Option<String>, HostRefusal> {
        let Some(Folder(folder)) = turn.host_context().get() else {
            return Ok(None);
        };
        Self::read(folder)?;
        Ok(Some((*folder).to_owned()))
    }

    async fn check_scope(&self, key: &str) -> Result<(), HostRefusal> {
        Self::read(key)
    }
}

async fn assistant(responses: Vec<ScriptedResponse>) -> (MockProvider, Assistant) {
    let (provider, config) = start_mock(responses).await;
    let assistant = Assistant::builder(
        NotesHost(Arc::default()),
        InMemorySessionStore::new(),
        config,
    )
    .memory(InMemoryMemoryStore::new())
    .memory_scopes(Folders)
    .build();
    (provider, assistant)
}

fn say_from(folder: &'static str, text: &str) -> ChatRequest {
    let mut request = say(text);
    request.host_context = HostContext::new(Folder(folder));
    request
}

fn remembering(content: &str) -> ScriptedResponse {
    let input = serde_json::json!({ "content": content, "kind": "fact", "scope": "scoped" });
    sse(&[
        tool_call_parts(0, Some("c1"), Some("remember"), &input.to_string()),
        finish_chunk_with_usage("tool_calls", 100, 5),
    ])
}

#[tokio::test]
async fn a_turn_remembers_in_its_own_scope() {
    let (provider, assistant) = assistant(vec![
        remembering("Reports are due on Friday."),
        reply("Kept."),
        reply("On Friday."),
        reply("I do not know."),
    ])
    .await;
    converse(&assistant, say_from("work", "Reports are due on Friday")).await;
    let kept = assistant.memory().unwrap().list(None, None).await.unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].scope, kept[0].scope_key.as_deref()),
        (MemoryScope::Scoped, Some("work"))
    );

    converse(&assistant, say_from("work", "When are they due?")).await;
    converse(&assistant, say_from("home", "When are they due?")).await;
    let requests = provider.requests().await;
    let reads = |index: usize| {
        requests[index]
            .to_string()
            .contains("Reports are due on Friday.")
    };
    assert!(reads(2), "the scope's next conversation reads it");
    assert!(!reads(3), "another scope's does not");
}

#[tokio::test]
async fn an_entry_is_kept_only_under_a_scope_the_host_knows() {
    let (_provider, assistant) = assistant(Vec::new()).await;
    let memory = assistant.memory().unwrap();
    let create = |key: &str| memory.create(MemoryDraft::scoped(key, MemoryKind::Fact, "x"));
    assert!(create("work").await.is_ok());
    assert!(matches!(
        create("attic").await,
        Err(MemoryError::Host(refusal)) if refusal.code() == "no_such_folder"
    ));
    assert!(matches!(
        create("broken").await,
        Err(MemoryError::Host(refusal)) if refusal.kind() == HostRefusalKind::Unavailable
    ));
}

#[tokio::test]
async fn a_scope_the_host_cannot_read_refuses_the_turn() {
    let (provider, assistant) = assistant(Vec::new()).await;
    assert!(matches!(
        assistant
            .start_turn(&alice(), say_from("broken", "hi"))
            .await,
        Err(TurnRefusal::Host(_))
    ));
    assert_eq!(provider.calls(), 0);
    assert!(
        assistant
            .sessions(&alice(), None, 10)
            .await
            .unwrap()
            .is_empty()
    );
}
