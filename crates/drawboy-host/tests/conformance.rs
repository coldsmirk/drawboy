//! The in-memory stores against the port conformance suite.

use drawboy_host::conformance;
use drawboy_host::in_memory::{
    InMemoryMemoryStore, InMemoryProviderStore, InMemoryRelay, InMemorySessionStore,
};

#[tokio::test]
async fn in_memory_sessions_conform() {
    conformance::sessions(|| async { InMemorySessionStore::new() }).await;
}

#[tokio::test]
async fn in_memory_providers_conform() {
    conformance::providers(|| async { InMemoryProviderStore::new() }).await;
}

#[tokio::test]
async fn in_memory_memories_conform() {
    conformance::memories(|| async { InMemoryMemoryStore::new() }).await;
}

#[tokio::test]
async fn in_memory_relay_conforms() {
    conformance::relay(|| async { InMemoryRelay::new() }).await;
}
