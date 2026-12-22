//! A database written by drawboy 0.6 is brought up to date and read whole: its providers, by their
//! kind for an id, with the models offered on them; its memories and their policy; and its
//! conversations, whose calls told what was asked in fields that are gone.

mod common;

use drawboy::{AssistantPart, MemoryKind, MemoryScope, ToolState, UiMessage, async_trait};
use drawboy_host::store::{MemoryStore, ProviderStore};
use drawboy_host::{Assistant, Host, HostRefusal, Models, Principal, TurnContext, TurnSetup};
use drawboy_postgres::{
    PgPool, PostgresMemoryStore, PostgresProviderStore, PostgresSessionStore, migrate,
};

/// The migrations 0.6 applied, as they were released.
const RELEASED: [(i32, &str, &str); 3] = [
    (
        1,
        "initial schema",
        include_str!("../src/migrations/0001_initial.sql"),
    ),
    (
        2,
        "offered models",
        include_str!("../src/migrations/0002_offered_models.sql"),
    ),
    (
        3,
        "parked cards and measured facts",
        include_str!("../src/migrations/0003_parked_cards_and_measured_facts.sql"),
    ),
];

/// What 0.6 had written.
const WRITTEN: &str = r#"
INSERT INTO drawboy_providers (provider, api_key, model, base_url, settings) VALUES
    ('deepseek', 'key-d', 'deepseek-v4-pro', '', '{}'),
    ('openai_compatible', 'key-v', 'qwen3', 'http://hall.invalid/v1', '{"context_window": 32000, "vision": true}');
INSERT INTO drawboy_offered_models (provider, model, label, facts, position, measured_at) VALUES
    ('openai_compatible', 'qwen3-mini', 'Mini', '{}', 0, 'http://hall.invalid/v1');
INSERT INTO drawboy_settings (key, value) VALUES
    ('assistant_state', '{"enabled": true, "active_provider": "openai_compatible"}'),
    ('memory_policy', '{"enabled": true, "platform_cap": 7, "scoped_cap": 9, "entry_max_chars": 300, "inject_budget_bytes": 4096}');
INSERT INTO drawboy_memories (id, scope, scope_key, kind, content) VALUES
    ('m-1', 'platform', NULL, 'preference', 'Metric units.'),
    ('m-2', 'scoped', 'work', 'fact', 'Reports are due on Friday.');
INSERT INTO drawboy_sessions (id, owner, title, length, parked_id, parked_kind) VALUES
    ('s-1', 'alice', 'Save a note', 5, 'c-9', 'approval');
INSERT INTO drawboy_entries (session_id, position, format, body) VALUES
    ('s-1', 0, 2, '{"kind":"user","message_id":"u-1","content":[{"type":"text","text":"Save a note"}]}'),
    ('s-1', 1, 2, '{"kind":"assistant","origin":{"provider":"openai_compatible","model":"qwen3-mini"},"content":[{"type":"tool_call","call_id":"c-1","name":"save_note","input":{"title":"Hello"}},{"type":"tool_call","call_id":"c-2","name":"save_note","input":{"title":"Bye"}}],"end":{"type":"tool_use"}}'),
    ('s-1', 2, 2, '{"kind":"tool_result","call_id":"c-1","name":"save_note","mutating":true,"asked":"approval","outcome":"denied","output":{"error":"declined"},"words":"In capitals"}'),
    ('s-1', 3, 2, '{"kind":"tool_result","call_id":"c-2","name":"save_note","mutating":true,"asked":"approval","outcome":"succeeded","output":{"saved":true}}'),
    ('s-1', 4, 2, '{"kind":"assistant","origin":{"provider":"openai_compatible","model":"qwen3-mini"},"content":[{"type":"text","text":"One saved."}],"end":{"type":"stop"}}');
"#;

async fn written_by_0_6(pool: &PgPool) {
    sqlx::query(
        "CREATE TABLE drawboy_schema_migrations (
            version    INTEGER PRIMARY KEY,
            name       TEXT NOT NULL,
            checksum   TEXT NOT NULL,
            applied_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
    )
    .execute(pool)
    .await
    .unwrap();
    for (version, name, sql) in RELEASED {
        sqlx::raw_sql(sql).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO drawboy_schema_migrations (version, name, checksum) VALUES ($1, $2, md5($3))",
        )
        .bind(version)
        .bind(name)
        .bind(sql)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::raw_sql(WRITTEN).execute(pool).await.unwrap();
}

struct Plain;

#[async_trait]
impl Host for Plain {
    async fn prepare(&self, _turn: &TurnContext) -> Result<TurnSetup, HostRefusal> {
        Ok(TurnSetup::new("You help."))
    }
}

#[tokio::test]
async fn a_database_written_by_0_6_is_read_whole() {
    let Some((pool, _guard)) = common::empty_database().await else {
        return;
    };
    written_by_0_6(&pool).await;
    migrate(&pool).await.expect("0.6's schema migrates");

    let providers = PostgresProviderStore::new(pool.clone());
    let stored = providers.list().await.unwrap();
    let named: Vec<(&str, &str, &str, &str)> = stored
        .iter()
        .map(|provider| {
            (
                provider.id.as_str(),
                provider.kind.as_str(),
                provider.label.as_str(),
                provider.api_key.expose(),
            )
        })
        .collect();
    assert_eq!(
        named,
        [
            ("deepseek", "deepseek", "", "key-d"),
            ("openai_compatible", "openai_compatible", "", "key-v"),
        ]
    );
    assert_eq!(stored[1].settings.context_window, Some(32_000));

    let memories = PostgresMemoryStore::new(pool.clone());
    let policy = memories.policy().await.unwrap().expect("the saved policy");
    assert_eq!((policy.global_cap, policy.scoped_cap), (7, 9));
    let mut kept: Vec<_> = memories
        .list(None, None)
        .await
        .unwrap()
        .into_iter()
        .map(|entry| (entry.id, entry.scope, entry.scope_key, entry.kind))
        .collect();
    kept.sort_by(|one, other| one.0.cmp(&other.0));
    assert_eq!(
        kept,
        [
            (
                "m-1".to_owned(),
                MemoryScope::Global,
                None,
                MemoryKind::Preference
            ),
            (
                "m-2".to_owned(),
                MemoryScope::Scoped,
                Some("work".to_owned()),
                MemoryKind::Fact
            ),
        ]
    );

    let sessions = PostgresSessionStore::new(pool.clone());
    let assistant = Assistant::builder(Plain, sessions, Models::managed(providers)).build();
    let status = assistant.status().await.unwrap();
    assert_eq!(
        status.default_model.as_deref(),
        Some("openai_compatible/qwen3")
    );
    let alice = Principal::new("alice");
    let session = assistant.session(&alice, "s-1", 0).await.unwrap();
    assert_eq!(session.title.as_deref(), Some("Save a note"));
    assert_eq!(
        session.model.as_deref(),
        Some("openai_compatible/qwen3-mini"),
        "it goes on with the model it ran on"
    );
    assert!(
        status
            .models
            .iter()
            .any(|choice| Some(choice.id.as_str()) == session.model.as_deref()),
        "which is offered still"
    );
    let Some(UiMessage::Assistant { parts, .. }) = session.messages.get(1) else {
        panic!("a reply: {:?}", session.messages);
    };
    let calls: Vec<(&str, bool)> = parts
        .iter()
        .filter_map(|part| match part {
            AssistantPart::Tool(call) => Some((
                call.tool_call_id.as_str(),
                matches!(call.state, ToolState::OutputDenied),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(calls, [("c-1", true), ("c-2", false)]);
}
