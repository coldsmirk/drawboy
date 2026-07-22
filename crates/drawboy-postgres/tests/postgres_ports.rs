//! Port-contract tests against a real Postgres, gated on `DRAWBOY_TEST_DATABASE_URL` (they
//! skip silently without it — CI without a database stays green). The database MUST be
//! dedicated: the suite truncates the drawboy tables wherever it runs, so it hard-refuses any
//! database whose name doesn't end in `_test`.
//!
//! Local run: `docker compose up -d postgres`, create the test database once
//! (`CREATE DATABASE drawboy_test OWNER drawboy`), then
//! `DRAWBOY_TEST_DATABASE_URL=postgres://drawboy:drawboy@localhost:55435/drawboy_test cargo test -p drawboy-postgres`.

use std::sync::Arc;
use std::time::Duration;

use drawboy::InteractionBroker;
use drawboy_axum::{
    CompletedTurn, DeleteOutcome, InsertOutcome, InteractionRelay, MemoryStore, NewMemory,
    ProviderStore, ProviderUpdate, SessionStore,
};
use drawboy_postgres::{
    PostgresMemoryStore, PostgresProviderStore, PostgresRelay, PostgresSessionStore, RelayListener,
    bootstrap_schema, connect,
};
use serde_json::json;
use uuid::Uuid;

/// Serializes the suite: every test truncates the shared tables, so concurrent tests would eat
/// each other's rows. The guard rides with the pool.
static GATE: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

async fn test_pool() -> Option<(sqlx::PgPool, tokio::sync::MutexGuard<'static, ()>)> {
    let Ok(url) = std::env::var("DRAWBOY_TEST_DATABASE_URL") else {
        eprintln!("DRAWBOY_TEST_DATABASE_URL not set; skipping postgres port tests");
        return None;
    };
    let guard = GATE.lock().await;
    let database = url.rsplit('/').next().unwrap_or_default();
    let database = database.split('?').next().unwrap_or_default();
    assert!(
        database.ends_with("_test"),
        "refusing to run destructive tests against '{database}' — the test database name must \
         end in _test"
    );
    let pool = connect(&url).await.expect("test database reachable");
    bootstrap_schema(&pool).await.expect("schema bootstraps");
    for table in [
        "drawboy_sessions",
        "drawboy_providers",
        "drawboy_settings",
        "drawboy_memories",
    ] {
        sqlx::query(&format!("TRUNCATE {table}"))
            .execute(&pool)
            .await
            .expect("truncate");
    }
    Some((pool, guard))
}

const LEASE: Duration = Duration::from_secs(60);

#[tokio::test]
async fn session_lease_lifecycle_is_fenced() {
    let Some((pool, _gate)) = test_pool().await else {
        return;
    };
    let store = PostgresSessionStore::new(pool);

    // Create claims at birth; the create is replayable under its token.
    let id = Uuid::new_v4().to_string();
    let token = Uuid::new_v4();
    let message = Uuid::new_v4().to_string();
    let created = store
        .create(&id, token, "标题", LEASE, &message)
        .await
        .unwrap();
    assert_eq!(created.turn_token, Some(token));
    assert_eq!(created.turn_message_id.as_deref(), Some(message.as_str()));
    let replayed = store
        .create(&id, token, "标题", LEASE, &message)
        .await
        .unwrap();
    assert_eq!(replayed.id, id);

    // A foreign claim is refused while the lease lives; the owner's re-claim succeeds.
    let foreign = Uuid::new_v4();
    assert!(
        store
            .claim(&id, foreign, LEASE, None)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .claim(&id, token, LEASE, Some(&message))
            .await
            .unwrap()
            .is_some()
    );

    // Renewal and checkpoint are token-fenced.
    assert!(store.renew(&id, token, LEASE).await.unwrap());
    assert!(!store.renew(&id, foreign, LEASE).await.unwrap());
    assert!(
        store
            .checkpoint(&id, json!([{ "role": "user", "content": "hi" }]), token)
            .await
            .unwrap()
    );
    let mid = store.get(&id).await.unwrap().unwrap();
    assert_eq!(
        mid.last_message_id,
        Some(message.clone()),
        "the checkpoint folds the send identity"
    );

    // Deleting under a live lease is refused.
    assert_eq!(store.delete(&id).await.unwrap(), DeleteOutcome::Locked);

    // The fenced commit persists and releases in one write; a replay reports false.
    let turn = CompletedTurn {
        token,
        history: json!([{ "role": "user", "content": "hi" }]),
        context_tokens: Some(42),
        summary: Some("memo".into()),
        summary_upto: 0,
        active_tool_groups: json!(["analysis"]),
    };
    assert!(store.complete(&id, turn.clone()).await.unwrap());
    assert!(
        !store.complete(&id, turn).await.unwrap(),
        "idempotent replay"
    );
    let done = store.get(&id).await.unwrap().unwrap();
    assert_eq!(done.turn_token, None);
    assert_eq!(done.locked_until, None);
    assert_eq!(done.context_tokens, Some(42));
    assert_eq!(done.active_tool_groups, json!(["analysis"]));

    // Search finds it by title and by memo; delete now succeeds.
    let hits = store.search("标题", 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    let hits = store.search("memo", 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(store.delete(&id).await.unwrap(), DeleteOutcome::Deleted);
    assert_eq!(store.delete(&id).await.unwrap(), DeleteOutcome::NotFound);
}

#[tokio::test]
async fn provider_rows_and_state_follow_the_first_save_convention() {
    let Some((pool, _gate)) = test_pool().await else {
        return;
    };
    let store = PostgresProviderStore::new(pool);

    assert!(store.state().await.unwrap().is_none(), "fresh install");

    // First save activates.
    store
        .put(
            "deepseek",
            ProviderUpdate {
                api_key: Some("k1".into()),
                model: "deepseek-v4-pro".into(),
                base_url: String::new(),
                context_window: None,
                vision: false,
            },
        )
        .await
        .unwrap();
    let state = store.state().await.unwrap().unwrap();
    assert!(state.enabled);
    assert_eq!(state.active_provider.as_deref(), Some("deepseek"));

    // The tri-state key: None keeps, "" clears.
    store
        .put(
            "deepseek",
            ProviderUpdate {
                api_key: None,
                model: "deepseek-v4-pro".into(),
                base_url: "https://proxy.example".into(),
                context_window: Some(100_000),
                vision: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(store.get("deepseek").await.unwrap().unwrap().api_key, "k1");
    store
        .put(
            "deepseek",
            ProviderUpdate {
                api_key: Some(String::new()),
                model: String::new(),
                base_url: String::new(),
                context_window: None,
                vision: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(store.get("deepseek").await.unwrap().unwrap().api_key, "");

    // Deleting the active provider clears the pointer.
    assert!(store.delete("deepseek").await.unwrap());
    let state = store.state().await.unwrap().unwrap();
    assert_eq!(state.active_provider, None);
    assert!(store.list().await.unwrap().is_empty());
}

#[tokio::test]
async fn memory_inserts_enforce_the_cap_and_for_turn_scopes() {
    let Some((pool, _gate)) = test_pool().await else {
        return;
    };
    let store = PostgresMemoryStore::new(pool);

    assert!(store.policy().await.unwrap().is_none());
    let policy = drawboy::MemorySettings::default();
    store.put_policy(&policy).await.unwrap();
    assert_eq!(store.policy().await.unwrap(), Some(policy));

    let entry = |scope: &str, key: Option<&str>, content: &str| NewMemory {
        id: Uuid::new_v4().to_string(),
        scope: scope.into(),
        scope_key: key.map(str::to_owned),
        kind: "fact".into(),
        content: content.into(),
        source_session: None,
    };

    // Cap = 2: the third platform insert is refused with the bucket's occupancy.
    assert!(matches!(
        store
            .insert(entry("platform", None, "一"), 2)
            .await
            .unwrap(),
        InsertOutcome::Inserted(_)
    ));
    assert!(matches!(
        store
            .insert(entry("platform", None, "二"), 2)
            .await
            .unwrap(),
        InsertOutcome::Inserted(_)
    ));
    let refused = store
        .insert(entry("platform", None, "三"), 2)
        .await
        .unwrap();
    assert!(matches!(
        refused,
        InsertOutcome::CapExceeded { count: 2, cap: 2 }
    ));

    // Scoped buckets count independently.
    let InsertOutcome::Inserted(scoped) = store
        .insert(entry("scoped", Some("erp"), "作用域条目"), 2)
        .await
        .unwrap()
    else {
        panic!("scoped bucket is empty; insert must land");
    };

    // for_turn: platform always; the scope's entries only for that key; disabled rows never.
    let erp = store.for_turn(Some("erp")).await.unwrap();
    assert_eq!(erp.len(), 3);
    let other = store.for_turn(Some("crm")).await.unwrap();
    assert_eq!(other.len(), 2);
    store
        .update(&scoped.id, "fact", "作用域条目", true)
        .await
        .unwrap();
    let erp = store.for_turn(Some("erp")).await.unwrap();
    assert_eq!(erp.len(), 2, "disabled entries are never injected");

    assert!(store.delete(&scoped.id).await.unwrap());
}

#[tokio::test]
async fn relay_broadcast_reaches_the_listening_broker() {
    let Some((pool, _gate)) = test_pool().await else {
        return;
    };
    let broker = Arc::new(InteractionBroker::new());
    RelayListener::new(pool.clone(), broker.clone()).spawn();
    // Give the LISTEN a moment to establish before notifying.
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Park a real interaction locally (AskQuestion registers with the broker and emits the
    // card frame), then answer it "from another replica" via NOTIFY. The frame receiver must
    // stay alive for the whole park — the closing channel is the tool's disconnect signal.
    use drawboy::{
        AskQuestion, ExecutionCursor, Frame, InteractionContext, InteractionPauses, Tool,
    };
    let (frames, mut frame_rx) = tokio::sync::mpsc::channel::<Frame>(8);
    let context = InteractionContext {
        broker: broker.clone(),
        frames,
        pauses: InteractionPauses::new(),
        cursor: ExecutionCursor::new(),
    };
    let ask = AskQuestion::new(context);
    let receiver = tokio::spawn(async move {
        ask.call(json!({"questions": [{"question": "在吗？"}]}))
            .await
    });
    let Some(Frame::InteractionRequest { id, .. }) = frame_rx.recv().await else {
        panic!("expected the question card frame");
    };

    // An unknown id broadcasts into silence (idempotent double-click behavior)…
    let relay = PostgresRelay::new(pool);
    relay
        .broadcast("no-such-interaction", &json!({"approved": true}))
        .await
        .unwrap();
    // …and the held id resolves the park through LISTEN.
    relay
        .broadcast(
            &id,
            &json!({"answers": [{"question": "在吗？", "selected": ["在"]}]}),
        )
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(5), receiver)
        .await
        .expect("the relayed answer unparks the tool")
        .unwrap();
    assert_eq!(result["answers"][0]["selected"][0], json!("在"));
}
