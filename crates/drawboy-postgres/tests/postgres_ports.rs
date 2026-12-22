//! The Postgres adapters against the port conformance suite and a real two-replica relay,
//! gated on `DRAWBOY_TEST_DATABASE_URL` (skipped without it). The database MUST be dedicated:
//! the suite drops and recreates the drawboy tables wherever it runs, so it refuses any database
//! whose name does not end in `_test`.
//!
//! Local run: `docker compose up -d postgres`, then
//! `DRAWBOY_TEST_DATABASE_URL=postgres://drawboy:drawboy@localhost:55435/drawboy_test cargo test -p drawboy-postgres`.

use sqlx::AssertSqlSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use drawboy::mock::{finish_chunk_with_usage, sse, start_mock, text_chunk, tool_call_parts};
use drawboy::{
    Frame, InteractionAnswer, RequestPurpose, TokenUsage, Tool, ToolContext, ToolEffect, ToolError,
    ToolOutput, ToolSet, Verdict, async_trait,
};
use drawboy_host::store::{
    KeyUpdate, OfferedModel, ProviderStore, ProviderUpdate, StoreError, UsageRecord, UsageRecorder,
};
use drawboy_host::{
    AnswerOutcome, Assistant, ChatRequest, Host, MemoryTools, Principal, TurnContext, conformance,
};
use drawboy_postgres::{
    PgPool, PostgresMemoryStore, PostgresProviderStore, PostgresRelay, PostgresSessionStore,
    PostgresUsage, connect, migrate,
};
use futures::StreamExt;
use serde_json::{Value, json};

/// The drawboy tables, children first.
const TABLES: &[&str] = &[
    "drawboy_entries",
    "drawboy_folds",
    "drawboy_sessions",
    "drawboy_offered_models",
    "drawboy_providers",
    "drawboy_settings",
    "drawboy_memories",
    "drawboy_interaction_answers",
    "drawboy_usage",
];

/// Every test resets the schema, so the suite runs one test at a time.
static GATE: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

/// A freshly migrated test database, or `None` when none is configured.
async fn database() -> Option<(PgPool, tokio::sync::MutexGuard<'static, ()>)> {
    let Ok(url) = std::env::var("DRAWBOY_TEST_DATABASE_URL") else {
        eprintln!("DRAWBOY_TEST_DATABASE_URL is not set; skipping the Postgres tests");
        return None;
    };
    let guard = GATE.lock().await;
    let name = url.rsplit('/').next().unwrap_or_default();
    let name = name.split('?').next().unwrap_or_default();
    assert!(
        name.ends_with("_test"),
        "refusing to reset '{name}': the test database's name must end in _test"
    );
    let pool = connect(&url).await.expect("the test database is reachable");
    for table in TABLES.iter().chain(&["drawboy_schema_migrations"]) {
        // The table names are this file's own constants.
        sqlx::query(AssertSqlSafe(format!(
            "DROP TABLE IF EXISTS {table} CASCADE"
        )))
        .execute(&pool)
        .await
        .expect("drop");
    }
    migrate(&pool).await.expect("the schema migrates");
    Some((pool, guard))
}

/// Empty every drawboy table (the conformance factories want fresh stores).
async fn truncate(pool: &PgPool) {
    sqlx::query(AssertSqlSafe(format!(
        "TRUNCATE {} CASCADE",
        TABLES.join(", ")
    )))
    .execute(pool)
    .await
    .expect("truncate");
}

#[tokio::test]
async fn migrations_apply_once_and_refuse_a_changed_history() {
    let Some((pool, _guard)) = database().await else {
        return;
    };
    migrate(&pool).await.expect("migrating again is a no-op");
    let (applied,): (i64,) = sqlx::query_as("SELECT count(*) FROM drawboy_schema_migrations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(applied, 4);
    sqlx::query("UPDATE drawboy_schema_migrations SET checksum = 'tampered' WHERE version = 1")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        migrate(&pool).await,
        Err(StoreError::Permanent(_))
    ));
    sqlx::query(
        "UPDATE drawboy_schema_migrations SET checksum = 'x', version = 99 WHERE version = 1",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        matches!(migrate(&pool).await, Err(StoreError::Permanent(_))),
        "a migration this build does not know refuses the boot"
    );
}

#[tokio::test]
async fn sessions_conform() {
    let Some((pool, _guard)) = database().await else {
        return;
    };
    conformance::sessions(|| async {
        truncate(&pool).await;
        PostgresSessionStore::new(pool.clone())
    })
    .await;
}

#[tokio::test]
async fn providers_conform() {
    let Some((pool, _guard)) = database().await else {
        return;
    };
    conformance::providers(|| async {
        truncate(&pool).await;
        PostgresProviderStore::new(pool.clone())
    })
    .await;
}

#[tokio::test]
async fn concurrent_offer_lists_each_land_whole() {
    let Some((pool, _guard)) = database().await else {
        return;
    };
    let store = PostgresProviderStore::new(pool.clone());
    for provider in ["deepseek", "openai"] {
        store
            .put(
                provider,
                &ProviderUpdate {
                    api_key: KeyUpdate::Set("sk".to_owned()),
                    model: String::new(),
                    base_url: String::new(),
                    settings: Default::default(),
                    offered: Vec::new(),
                },
            )
            .await
            .unwrap();
    }
    let list = |provider: &str, models: &[&str]| -> Vec<OfferedModel> {
        models
            .iter()
            .map(|model| OfferedModel {
                provider: provider.to_owned(),
                model: (*model).to_owned(),
                label: (*model).to_owned(),
                facts: Default::default(),
                measured_at: String::new(),
            })
            .collect()
    };
    let (first, second) = (
        list("deepseek", &["deepseek-v4-flash", "deepseek-v4-pro"]),
        list("openai", &["gpt-6-sol"]),
    );
    // Two operators replace the list at once, from an empty table each time: both saves land,
    // one after the other, and the survivor is one list whole — never a collision on positions.
    for _ in 0..20 {
        store.set_offered(&[]).await.unwrap();
        let (a, b) = tokio::join!(store.set_offered(&first), store.set_offered(&second));
        a.expect("the first save lands");
        b.expect("the second save lands");
        let now = store.offered().await.unwrap();
        assert!(now == first || now == second, "{now:?}");
    }
}

#[tokio::test]
async fn memories_conform() {
    let Some((pool, _guard)) = database().await else {
        return;
    };
    conformance::memories(|| async {
        truncate(&pool).await;
        PostgresMemoryStore::new(pool.clone())
    })
    .await;
}

#[tokio::test]
async fn the_relay_conforms() {
    let Some((pool, _guard)) = database().await else {
        return;
    };
    conformance::relay(|| async {
        truncate(&pool).await;
        PostgresRelay::new(pool.clone())
    })
    .await;
}

#[tokio::test]
async fn usage_rows_are_recorded() {
    let Some((pool, _guard)) = database().await else {
        return;
    };
    let record = UsageRecord {
        session_id: "s1".to_owned(),
        owner: Principal::new("alice"),
        provider: "deepseek".to_owned(),
        model: "deepseek-v4-pro".to_owned(),
        purpose: RequestPurpose::Round,
        usage: TokenUsage {
            input: 200,
            cache_read: 800,
            cache_write: 0,
            output: 20,
            reasoning: 5,
        },
        cost_usd: Some(0.0012),
        recorded_at: chrono::Utc::now(),
    };
    PostgresUsage::new(pool.clone())
        .record(&[record.clone(), record])
        .await
        .unwrap();
    let (rows, cached): (i64, i64) = sqlx::query_as(
        "SELECT count(*), sum(cache_read_tokens)::bigint FROM drawboy_usage WHERE owner = 'alice'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((rows, cached), (2, 1_600));
}

struct SaveNote(Arc<AtomicUsize>);

#[async_trait]
impl Tool for SaveNote {
    fn name(&self) -> &str {
        "save_note"
    }

    fn description(&self) -> &str {
        "Save a note."
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object" })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }

    async fn call(&self, _input: Value, _context: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({ "saved": true }).into())
    }
}

struct NotesHost(Arc<AtomicUsize>);

impl Host for NotesHost {
    fn system_prompt(&self) -> &str {
        "You take notes."
    }

    fn tools(&self, _turn: &TurnContext, _memory: &MemoryTools) -> ToolSet {
        ToolSet::new().tool_requiring_approval(SaveNote(self.0.clone()))
    }
}

#[tokio::test]
async fn an_answer_reaches_a_card_parked_on_another_replica() {
    let Some((pool, _guard)) = database().await else {
        return;
    };
    let (_provider, config) = start_mock(vec![
        sse(&[
            tool_call_parts(0, Some("c1"), Some("save_note"), "{}"),
            finish_chunk_with_usage("tool_calls", 100, 5),
        ]),
        sse(&[
            text_chunk("Saved."),
            finish_chunk_with_usage("stop", 120, 3),
        ]),
    ])
    .await;
    let saves = Arc::new(AtomicUsize::new(0));
    let replica = || {
        Assistant::builder(NotesHost(saves.clone()))
            .sessions(PostgresSessionStore::new(pool.clone()))
            .providers(PostgresProviderStore::new(pool.clone()))
            .memories(PostgresMemoryStore::new(pool.clone()))
            .usage(PostgresUsage::new(pool.clone()))
            .relay(PostgresRelay::new(pool.clone()))
            .env_bootstrap(Some(config.clone()))
            .build()
    };
    let running = replica();
    let other = replica();
    // Let both listeners connect.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let alice = Principal::new("alice");
    let mut stream = running
        .start_turn(
            &alice,
            ChatRequest {
                message: "save it".to_owned(),
                ..ChatRequest::default()
            },
        )
        .await
        .unwrap();
    let mut session_id = String::new();
    let mut frames = Vec::new();
    while let Some(frame) = stream.next().await {
        if let Frame::TurnStart { session_id: id, .. } = &frame {
            session_id = id.clone();
        }
        if let Frame::InteractionRequest { interaction, .. } = &frame {
            let outcome = other
                .answer(
                    &alice,
                    &session_id,
                    interaction.id(),
                    InteractionAnswer::Approval(Verdict::Approved),
                )
                .await
                .unwrap();
            assert_eq!(outcome, AnswerOutcome::Relayed);
        }
        frames.push(frame);
    }
    assert_eq!(
        frames.last(),
        Some(&Frame::Finish {
            reason: drawboy::FinishReason::Stop
        })
    );
    assert_eq!(saves.load(Ordering::SeqCst), 1);
    let view = other.session(&alice, &session_id, 0).await.unwrap();
    assert!(!view.turn_active);
    assert_eq!(view.length, 4);
    let (recorded,): (i64,) = sqlx::query_as("SELECT count(*) FROM drawboy_usage")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(recorded, 2);
}
