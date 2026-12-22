//! What a host establishes about a request beside its principal reaches the turn's hooks.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use drawboy::mock::{finish_chunk, sse, start_mock, text_chunk};
use drawboy_host::in_memory::{InMemoryMemoryStore, InMemoryProviderStore, InMemorySessionStore};
use drawboy_host::{
    Assistant, ChatRequest, Host, HostContext, HostRefusal, Models, Principal, TurnContext,
    TurnSetup,
};
use futures::StreamExt;

/// The tenant a request came in on, as a host's middleware establishes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tenant(u32);

/// Records what each turn's hooks were handed.
struct TenantHost {
    seen: Arc<Mutex<Vec<Option<Tenant>>>>,
}

#[async_trait]
impl Host for TenantHost {
    async fn prepare(&self, turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        self.seen
            .lock()
            .expect("the record of hooks")
            .push(turn.host_context().get::<Tenant>().copied());
        Ok(TurnSetup::new("You answer."))
    }
}

#[tokio::test]
async fn a_turns_hooks_are_handed_what_the_host_established_of_its_request() {
    let (_provider, config) =
        start_mock(vec![sse(&[text_chunk("Hello."), finish_chunk("stop")])]).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let assistant = Assistant::builder(
        TenantHost { seen: seen.clone() },
        InMemorySessionStore::default(),
        Models::managed(InMemoryProviderStore::default()).seeded_by(config),
    )
    .memory(InMemoryMemoryStore::default())
    .build();
    let request = {
        let mut request = ChatRequest::new("hi");
        request.host_context = HostContext::new(Tenant(7));
        request
    };
    assistant
        .start_turn(&Principal::new("alice"), request)
        .await
        .expect("the turn starts")
        .collect::<Vec<_>>()
        .await;
    assert_eq!(
        *seen.lock().expect("the record of hooks"),
        [Some(Tenant(7))]
    );
}

#[test]
fn a_host_context_answers_only_the_type_it_holds() {
    let context = HostContext::new(Tenant(1));
    assert_eq!(context.get::<Tenant>(), Some(&Tenant(1)));
    assert_eq!(context.get::<String>(), None);
    assert_eq!(HostContext::default().get::<Tenant>(), None);
    assert_eq!(format!("{context:?}"), "HostContext(..)");
}
