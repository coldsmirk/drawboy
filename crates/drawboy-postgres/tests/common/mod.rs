//! The dedicated test database, which one test at a time has to itself.

use drawboy_postgres::{PgPool, connect};
use sqlx::AssertSqlSafe;

/// The drawboy tables, children first.
pub const TABLES: &[&str] = &[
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

/// The test database with nothing of drawboy in it, or `None` when none is configured.
pub async fn empty_database() -> Option<(PgPool, tokio::sync::MutexGuard<'static, ()>)> {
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
    Some((pool, guard))
}
